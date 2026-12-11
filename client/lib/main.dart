import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:fluent_ui/fluent_ui.dart' show FluentLocalizations;
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:path_provider/path_provider.dart';
import 'package:yaru/yaru.dart';

import 'backend/backend_factory.dart';
import 'backend/ffi_backend.dart';
import 'backend/http_backend.dart';
import 'backend/synap_backend.dart';
import 'host/debug_preview.dart';
import 'host/flat_kit.dart';
import 'host/platform.dart';
import 'host/settings_page.dart' show SettingsPage;
import 'host/slots.dart';
import 'host/workbench_shell.dart';
import 'store/range_store.dart';
import 'views/create_form.dart';
import 'views/generic_trait_view.dart';
import 'views/lab_pages.dart';

/// synap-client：单包多端。UI 只依赖 `SynapBackend`，接线按平台装配：
///
/// - io（Android/iOS/Linux/macOS/Windows）：`hook/build.dart` 随构建编
///   `synap-bridge`，默认 `FfiBackend` 本地内核；设置页可切远端节点。
/// - Web：纯 Dart，不编 Rust、不含 wasm 后端，常驻 `HttpBackend`，
///   由 `synap-node` 托管 `build/web`（008 §二）。
///
/// 预览别的端（二选一，不叠加）：
/// - 设置页宫格（debug 包右上齿轮）：点选即时换肤；
/// - 启动参数：flutter run --dart-define=PREVIEW_PLATFORM=windows。
Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  const preview = String.fromEnvironment('PREVIEW_PLATFORM', defaultValue: '');
  if (preview.isNotEmpty) {
    debugDefaultTargetPlatformOverride = switch (preview) {
      'windows' => TargetPlatform.windows,
      'macos' => TargetPlatform.macOS,
      'ios' => TargetPlatform.iOS,
      'android' => TargetPlatform.android,
      'linux' => TargetPlatform.linux,
      _ => null,
    };
  }
  await initBundledBackend();
  const nodeUrl = String.fromEnvironment(
    'SYNAP_NODE_URL',
    defaultValue: 'http://127.0.0.1:8790',
  );
  runApp(SynapClientApp(nodeUrl: nodeUrl));
}

class SynapClientApp extends StatelessWidget {
  const SynapClientApp({super.key, required this.nodeUrl});

  final String nodeUrl;

  @override
  Widget build(BuildContext context) {
    // previewTarget 一变，整机重建，主题与壳同步切换。
    // FluentTheme 置顶：任何位置的 fluent widget 都能找到主题。
    return ValueListenableBuilder(
      valueListenable: previewTarget,
      builder: (context, _, _) {
        return fluent.FluentTheme(
          data: fluent.FluentThemeData.light(),
          child: MaterialApp(
            title: 'synap',
            theme: useFlatWeb
                ? buildFlatTheme()
                : useYaru
                    ? yaruLight
                    : ThemeData(
                        useMaterial3: true, colorSchemeSeed: FlatTokens.seed),
            localizationsDelegates: const [
              ...GlobalMaterialLocalizations.delegates,
              FluentLocalizations.delegate,
            ],
            home: WorkbenchPage(nodeUrl: nodeUrl),
          ),
        );
      },
    );
  }
}

/// 工作台首页：槽位来自 host，数据来自 backend + RangeStore + 通用视图。
class WorkbenchPage extends StatefulWidget {
  const WorkbenchPage({super.key, required this.nodeUrl});

  final String nodeUrl;

  @override
  State<WorkbenchPage> createState() => _WorkbenchPageState();
}

class _WorkbenchPageState extends State<WorkbenchPage> {
  late TextEditingController _node;
  late SynapBackend _backend;
  // io 默认本地（FfiBackend），Web 工厂直接给 HttpBackend。
  RangeStore? _store;
  bool _useRemote = false;
  final ScrollController _scroll = ScrollController();
  String _status = '未连接';
  List<String> _projections = [];
  String? _projection;
  Map<String, dynamic>? _catalog;

  bool get _httpCapable => _backend is HttpBackend;

  @override
  void initState() {
    super.initState();
    _node = TextEditingController(text: widget.nodeUrl);
    _backend = createDefaultBackend(widget.nodeUrl);
    _useRemote = _backend is HttpBackend;
    _scroll.addListener(_onScroll);
    _connect();
  }

  @override
  void dispose() {
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    _store?.dispose();
    _node.dispose();
    _backend.close();
    super.dispose();
  }

  void _onStore() {
    if (mounted) setState(() {});
  }

  void _onScroll() {
    final s = _store;
    if (s == null || s.loadingMore) return;
    if (s.hasMore && _scroll.position.extentAfter < 800) s.loadMore();
    if (s.canLoadBefore && _scroll.position.extentBefore < 400) s.loadBefore();
  }

  Future<void> _connect() async {
    _store?.removeListener(_onStore);
    _store?.dispose();
    _store = null;
    await _backend.close();
    _backend = (_useRemote || !kBundledBackend)
        ? HttpBackend(baseUrl: _node.text.trim())
        : createDefaultBackend(_node.text.trim());
    if (_backend is FfiBackend) {
      // 本地模式：打开（没有就建）应用目录下的库，与节点 `serve` 同一个 open。
      final dir = await getApplicationSupportDirectory();
      await (_backend as FfiBackend).openVault(
        dataDir: '${dir.path}/synap-vault',
        serverName: 'synap-client',
      );
    }
    try {
      final status = await _backend.status();
      final catalog = await _backend.catalog();
      final projs = <String>[
        for (final p in (catalog['projections'] as List? ?? const []))
          if (p is Map && p['name'] is String) p['name'] as String,
      ]..sort();
      if (!mounted) return;
      final proj = projs.contains('lab/recent')
          ? 'lab/recent'
          : projs.contains('mem/recent')
              ? 'mem/recent'
              : (projs.isEmpty ? null : projs.first);
      RangeStore? store;
      if (proj != null) {
        store = RangeStore(backend: _backend, projection: proj);
        store.addListener(_onStore);
      }
      final root = status['root'];
      final suffix =
          root is String && root.length >= 8 ? ' · root ${root.substring(0, 8)}…' : '';
      final via = _backend is HttpBackend ? '远端' : '本地';
      setState(() {
        _status = '已连接（$via）：${status['server_name'] ?? status}$suffix';
        _projections = projs;
        _projection = proj;
        _catalog = catalog;
        _store = store;
      });
      store?.start();
    } on UnimplementedError catch (e) {
      // 兜底：某后端方法尚未落地时，引导切另一路。
      if (!mounted) return;
      setState(() => _status = '后端方法未就绪：${e.message}。可切另一路重试。');
    } catch (e) {
      if (mounted) setState(() => _status = '连接失败：$e');
    }
  }

  Future<void> _capture() async {
    final id = await openCreateForm(context, _backend, _catalog);
    // 新实体未必在当前投影里：成功就直接打开详情不依赖列表出现它。
    if (id != null && mounted) {
      await Navigator.of(context).push(
        MaterialPageRoute(builder: (_) => EntityPage(backend: _backend, id: id)),
      );
    }
  }

  void _openSettings() {
    Navigator.of(context).push(
      MaterialPageRoute(
        builder: (_) => _ConnectionSettingsPage(
          node: _node,
          useRemote: _useRemote,
          onChanged: (v) {
            setState(() => _useRemote = v);
            _connect();
          },
          httpBackend: _httpCapable ? _backend as HttpBackend : null,
          catalog: _catalog,
          defaultProjection: _projection ?? 'lab/recent',
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final store = _store;
    final rows = store?.rows ?? const <WindowRow>[];
    return WorkbenchShell(
      onOpenSettings: kDebugMode ? _openSettings : null,
      capture: CaptureBar(
        hint: '记下、打开最近的东西、搜索——零插件时也能用。',
        onCapture: _capture,
      ),
      reader: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: _projections.isEmpty
                    ? const Text('该库暂无可用投影')
                    : DropdownButton<String>(
                        value: _projection,
                        isExpanded: true,
                        items: [
                          for (final p in _projections)
                            DropdownMenuItem(value: p, child: Text(p)),
                        ],
                        onChanged: (v) {
                          if (v == null) return;
                          setState(() => _projection = v);
                          _store?.switchProjection(v);
                        },
                      ),
              ),
              const SizedBox(width: 8),
              OutlinedButton(onPressed: store?.refresh, child: const Text('刷新')),
            ],
          ),
          if (store?.error != null)
            Text('订阅/读取失败：${store?.error}',
                style: const TextStyle(color: Colors.red)),
          const SizedBox(height: 4),
          Expanded(
            child: store == null || (rows.isEmpty && store.loading)
                ? const Center(child: Text('空：先确认节点已 serve 且投影名正确'))
                : ListView.builder(
                    controller: _scroll,
                    itemCount: rows.length + (store.hasMore ? 1 : 0),
                    findChildIndexCallback: (key) {
                      final valueKey = key as ValueKey<String>?;
                      if (valueKey == null) return null;
                      final i = rows.indexWhere((r) => r.key == valueKey.value);
                      return i < 0 ? null : i;
                    },
                    itemBuilder: (context, i) {
                      if (i >= rows.length) {
                        return const Padding(
                          padding: EdgeInsets.all(16),
                          child: Center(child: CircularProgressIndicator()),
                        );
                      }
                      final row = rows[i];
                      return FallbackRowTile(
                        key: ValueKey(row.key),
                        backend: _backend,
                        rowKey: row.key,
                        value: row.value,
                      );
                    },
                  ),
          ),
        ],
      ),
      contextPane: ContextPane(
        status: _status,
        projections: _projections,
        onReconnect: _store?.reconnect,
        disconnected: _store?.disconnected ?? false,
      ),
      actions: ActionsPane(
        status: _status,
        useRemote: _useRemote,
        onSwitchBackend: kBundledBackend
            ? (v) {
                setState(() => _useRemote = v);
                _connect();
              }
            : null,
      ),
    );
  }
}

/// 设置页：连接（本地 / 远端）+ 外观预览 + 调试入口。
class _ConnectionSettingsPage extends StatefulWidget {
  const _ConnectionSettingsPage({
    required this.node,
    required this.useRemote,
    required this.onChanged,
    required this.httpBackend,
    required this.catalog,
    required this.defaultProjection,
  });

  final TextEditingController node;
  final bool useRemote;
  final ValueChanged<bool> onChanged;
  final HttpBackend? httpBackend;
  final Map<String, dynamic>? catalog;
  final String defaultProjection;

  @override
  State<_ConnectionSettingsPage> createState() => _ConnectionSettingsPageState();
}

class _ConnectionSettingsPageState extends State<_ConnectionSettingsPage> {
  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('设置')),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          Text('连接', style: Theme.of(context).textTheme.titleMedium),
          const SizedBox(height: 8),
          if (kBundledBackend)
            SegmentedButton<bool>(
              segments: const [
                ButtonSegment(value: false, label: Text('本地后端')),
                ButtonSegment(value: true, label: Text('远端节点')),
              ],
              selected: {widget.useRemote},
              onSelectionChanged: (s) => widget.onChanged(s.first),
            )
          else
            const Text('Web 版常驻远端连接（008 §二），不内置后端。'),
          const SizedBox(height: 8),
          TextField(
            controller: widget.node,
            style: const TextStyle(fontFamily: 'monospace', fontSize: 13),
            decoration: const InputDecoration(
              labelText: '节点 URL',
              hintText: 'http://127.0.0.1:8790',
              isDense: true,
              border: OutlineInputBorder(),
            ),
            onSubmitted: (_) => widget.onChanged(widget.useRemote),
          ),
          const SizedBox(height: 24),
          Text('调试', style: Theme.of(context).textTheme.titleMedium),
          const SizedBox(height: 8),
          FilledButton.tonal(
            onPressed: widget.httpBackend == null
                ? null
                : () => Navigator.of(context).push(
                      MaterialPageRoute(
                        builder: (_) => _LabPage(
                          backend: widget.httpBackend!,
                          catalog: widget.catalog,
                          defaultProjection: widget.defaultProjection,
                        ),
                      ),
                    ),
            child: const Text('打开查询 / 订阅 / 目录检查器'),
          ),
          if (widget.httpBackend == null)
            const Text('本地后端模式下无 HTTP 检查器：先切到远端节点。'),
          const SizedBox(height: 24),
          Text('外观', style: Theme.of(context).textTheme.titleMedium),
          const SizedBox(height: 8),
          FilledButton.tonal(
            onPressed: () => Navigator.of(context).push(
              MaterialPageRoute(builder: (_) => const SettingsPage()),
            ),
            child: const Text('预览平台皮肤'),
          ),
        ],
      ),
    );
  }
}

class _LabPage extends StatelessWidget {
  const _LabPage({
    required this.backend,
    required this.catalog,
    required this.defaultProjection,
  });

  final HttpBackend backend;
  final Map<String, dynamic>? catalog;
  final String defaultProjection;

  @override
  Widget build(BuildContext context) {
    return DefaultTabController(
      length: 3,
      child: Scaffold(
        appBar: AppBar(
          title: const Text('检查器'),
          bottom: const TabBar(
            tabs: [Tab(text: '查询'), Tab(text: '订阅'), Tab(text: '目录')],
          ),
        ),
        body: TabBarView(
          children: [
            QueryPane(backend: backend, defaultProjection: defaultProjection),
            WatchPane(backend: backend, defaultProjection: defaultProjection),
            CatalogPane(backend: backend, catalog: catalog),
          ],
        ),
      ),
    );
  }
}
