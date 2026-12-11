import 'package:flutter/material.dart';

import '../backend/backend_factory.dart';
import '../backend/http_backend.dart';
import '../backend/synap_backend.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/live_host_views.dart';
import '../store/range_store.dart';
import '../views/create_form.dart';
import '../views/generic_trait_view.dart';
import '../views/lab_pages.dart';

/// 真实后端连接工作台：完整保留既有 `SynapBackend`（本地 FFI / 远端 HTTP）+ `RangeStore`
/// + 默认证据视图与检查器能力，待 `synap-bridge` 就绪后与场景壳无缝汇合。
class LiveNodePage extends StatefulWidget {
  const LiveNodePage({
    super.key,
    required this.nodeUrl,
    required this.initialRemote,
  });

  final String nodeUrl;
  final bool initialRemote;

  @override
  State<LiveNodePage> createState() => _LiveNodePageState();
}

class _LiveNodePageState extends State<LiveNodePage> {
  late TextEditingController _urlCtrl;
  late bool _useRemote;
  SynapBackend? _backend;
  RangeStore? _store;
  String _status = '准备连接…';
  List<String> _projections = const [];
  String? _projection;
  Map<String, dynamic>? _catalog;

  @override
  void initState() {
    super.initState();
    _urlCtrl = TextEditingController(text: widget.nodeUrl);
    _useRemote = !kBundledBackend || widget.initialRemote;
    _connect();
  }

  @override
  void dispose() {
    _store?.removeListener(_onStore);
    _store?.dispose();
    _backend?.close();
    _urlCtrl.dispose();
    super.dispose();
  }

  void _onStore() {
    if (mounted) setState(() {});
  }

  Future<void> _connect() async {
    _store?.removeListener(_onStore);
    _store?.dispose();
    _store = null;
    await _backend?.close();

    final backend = (_useRemote || !kBundledBackend)
        ? HttpBackend(baseUrl: _urlCtrl.text.trim())
        : createDefaultBackend(_urlCtrl.text.trim());
    _backend = backend;

    setState(() => _status = '正在连接…');
    try {
      final status = await backend.status();
      final catalog = await backend.catalog();
      final projs = <String>[
        for (final p in (catalog['projections'] as List? ?? const []))
          if (p is Map && p['name'] is String) p['name'] as String,
      ]..sort();
      if (!mounted) return;
      final proj = projs.contains('mem/recent')
          ? 'mem/recent'
          : projs.contains('lab/recent')
              ? 'lab/recent'
              : (projs.isEmpty ? null : projs.first);
      RangeStore? store;
      if (proj != null) {
        store = RangeStore(backend: backend, projection: proj);
        store.addListener(_onStore);
      }
      setState(() {
        _status =
            '已连接（${backend is HttpBackend ? '远端 HTTP' : '本地 FFI'}）：${status['server_name'] ?? status}';
        _projections = projs;
        _projection = proj;
        _catalog = catalog;
        _store = store;
      });
      store?.start();
    } on UnimplementedError catch (e) {
      if (!mounted) return;
      setState(() => _status = '本地 FFI 内核接口仍在开发中：${e.message}');
    } catch (e) {
      if (mounted) setState(() => _status = '连接失败：$e');
    }
  }

  void _openEntity(BuildContext context, SynapBackend backend, String id) {
    Navigator.of(context).push(
      MaterialPageRoute(
        builder: (ctx) => Scaffold(
          appBar: AppBar(title: Text('记录 ${shortId(id)}')),
          body: LiveEntityPageView(
            backend: backend,
            entityId: id,
            catalog: _catalog,
            onOpenEntity: (nextId) => _openEntity(ctx, backend, nextId),
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final store = _store;
    final rows = store?.rows ?? const <WindowRow>[];
    final backend = _backend;

    return Scaffold(
      appBar: AppBar(
        title: const Text('实时节点连接（SynapBackend）'),
        actions: [
          if (backend is HttpBackend)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: SynapButton(
                label: '协议检查器',
                kind: SynapButtonKind.ghost,
                compact: true,
                onPressed: () => Navigator.of(context).push(
                  MaterialPageRoute(
                    builder: (_) => _LabInspectorPage(
                      backend: backend,
                      catalog: _catalog,
                      defaultProjection: _projection ?? 'mem/recent',
                    ),
                  ),
                ),
              ),
            ),
        ],
      ),
      body: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            SynapSurface(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Expanded(
                        child: Text(_status,
                            style: t.textStyle(SynapTextRole.subtitle)),
                      ),
                      if (kBundledBackend)
                        SynapSegment<bool>(
                          value: _useRemote,
                          items: const [
                            (value: false, label: '本地 FFI', icon: null),
                            (value: true, label: '远端 HTTP', icon: null),
                          ],
                          onChanged: (v) {
                            setState(() => _useRemote = v);
                            _connect();
                          },
                        )
                      else
                        const SynapBadge(
                          label: 'Web 仅支持远端 HTTP',
                          tone: SynapTone.accent,
                        ),
                    ],
                  ),
                  if (_useRemote || !kBundledBackend) ...[
                    const SizedBox(height: 10),
                    Row(
                      children: [
                        Expanded(
                          child: SynapTextField(
                            controller: _urlCtrl,
                            hintText: 'http://127.0.0.1:8790',
                            onSubmitted: (_) => _connect(),
                          ),
                        ),
                        const SizedBox(width: 8),
                        SynapButton(
                          label: '连接',
                          kind: SynapButtonKind.primary,
                          onPressed: _connect,
                        ),
                      ],
                    ),
                  ],
                ],
              ),
            ),
            const SizedBox(height: 12),
            Row(
              children: [
                Expanded(
                  child: _projections.isEmpty
                      ? Text('暂无可用投影', style: t.textStyle(SynapTextRole.caption))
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
                SynapButton(
                  label: '新建',
                  icon: Icons.add_rounded,
                  compact: true,
                  onPressed: backend == null
                      ? null
                      : () async {
                          final id =
                              await openCreateForm(context, backend, _catalog);
                          if (id != null && context.mounted) {
                            _openEntity(context, backend, id);
                          }
                        },
                ),
                const SizedBox(width: 6),
                SynapButton(
                  label: '刷新',
                  kind: SynapButtonKind.ghost,
                  compact: true,
                  onPressed: store?.refresh,
                ),
              ],
            ),
            const SizedBox(height: 8),
            Expanded(
              child: SynapSurface(
                padding: EdgeInsets.zero,
                child: store == null || rows.isEmpty
                    ? Center(
                        child: Text(
                          store?.error ?? '未加载到投影行：确认 synap-node 已启动',
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                      )
                    : ListView.separated(
                        itemCount: rows.length,
                        separatorBuilder: (_, _) => const SynapDivider(),
                        itemBuilder: (context, i) => FallbackRowTile(
                          key: ValueKey(rows[i].key),
                          backend: backend!,
                          rowKey: rows[i].key,
                          value: rows[i].value,
                          onOpen: (openId) =>
                              _openEntity(context, backend, openId),
                        ),
                      ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _LabInspectorPage extends StatelessWidget {
  const _LabInspectorPage({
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
          title: const Text('协议检查器'),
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
