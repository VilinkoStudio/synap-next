import 'dart:convert';

import 'package:flutter/material.dart';

import 'backend.dart';
import 'lab_pages.dart';
import 'window_controller.dart';

/// Web 薄客户端入口：常驻远端连接，无本地库、无 wasm 后端。
///
/// 启动：`flutter run -d web-server --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8795`
void main() {
  const nodeUrl = String.fromEnvironment(
    'SYNAP_NODE_URL',
    defaultValue: 'http://127.0.0.1:8790',
  );
  runApp(SynapWebApp(nodeUrl: nodeUrl));
}

class SynapWebApp extends StatelessWidget {
  const SynapWebApp({super.key, required this.nodeUrl});

  final String nodeUrl;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'synap web',
      theme: ThemeData(useMaterial3: true, colorSchemeSeed: Colors.teal),
      home: HomePage(nodeUrl: nodeUrl),
    );
  }
}

class HomePage extends StatefulWidget {
  const HomePage({super.key, required this.nodeUrl});

  final String nodeUrl;

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> with SingleTickerProviderStateMixin {
  late final TextEditingController _node;
  late final TabController _tabs;
  late SynapBackend _backend;
  WindowController? _windows;
  final ScrollController _scroll = ScrollController();
  String _status = '未连接';
  List<String> _projections = [];
  String? _projection;
  Map<String, dynamic>? _catalog;

  @override
  void initState() {
    super.initState();
    _node = TextEditingController(text: widget.nodeUrl);
    _tabs = TabController(length: 4, vsync: this)..addListener(_onTab);
    _backend = SynapBackend(baseUrl: widget.nodeUrl);
    _scroll.addListener(_onScroll);
    _connect();
  }

  @override
  void dispose() {
    _tabs.removeListener(_onTab);
    _tabs.dispose();
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    _windows?.removeListener(_onWindows);
    _windows?.dispose();
    _node.dispose();
    _backend.close();
    super.dispose();
  }

  void _onTab() {
    if (mounted) setState(() {});
  }

  void _onWindows() {
    if (mounted) setState(() {});
  }

  void _onScroll() {
    final c = _windows;
    if (c == null || c.loadingMore) return;
    // 距尾部还有一屏时预读续页：controller 拿 `next` 定新末端，
    // 再订阅覆盖已加载范围的 `span`，旧画面首帧成功才替换。
    if (c.hasMore && _scroll.position.extentAfter < 800) c.loadMore();
    // 滚到顶部且上方还有行时往回加载（`backward`），锚回已加载范围。
    if (c.canLoadBefore && _scroll.position.extentBefore < 400) c.loadBefore();
  }

  Future<void> _connect() async {
    _windows?.removeListener(_onWindows);
    _windows?.dispose();
    _windows = null;
    _backend.close();
    _backend = SynapBackend(baseUrl: _node.text.trim());
    try {
      final status = await _backend.status();
      final catalog = await _backend.catalog();
      final projs = <String>[
        for (final p in (catalog['projections'] as List? ?? const []))
          if (p is Map && p['name'] is String) p['name'] as String,
      ]..sort();
      if (!mounted) return;
      // 实验床优先 lab/recent，其次记忆库最近动态，其它库拿第一个可用投影。
      final proj = projs.contains('lab/recent')
          ? 'lab/recent'
          : projs.contains('mem/recent')
              ? 'mem/recent'
              : (projs.isEmpty ? null : projs.first);
      WindowController? controller;
      if (proj != null) {
        controller = WindowController(backend: _backend, projection: proj);
        controller.addListener(_onWindows);
      }
      final root = status['root'];
      final suffix =
          root is String && root.length >= 8 ? ' · root ${root.substring(0, 8)}…' : '';
      setState(() {
        _status = '已连接：${status['server_name'] ?? status}$suffix';
        _projections = projs;
        _projection = proj;
        _catalog = catalog;
        _windows = controller;
      });
      controller?.start();
    } catch (e) {
      if (mounted) setState(() => _status = '连接失败：$e');
    }
  }

  void _snack(String text, {bool error = false}) {
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(
      content: Text(text),
      backgroundColor: error ? Colors.red.shade700 : null,
    ));
  }

  String? _entityId(dynamic value) {
    if (value is! Map) return null;
    final id = value['id'];
    if (id is String) return id;
    if (id is Map && id[r'$ref'] is String) return id[r'$ref'] as String;
    return null;
  }

  Future<void> _setDone(String id, bool done) async {
    try {
      await _backend.callEntity(
          id, 'std/Checkable@1', 'set_done', {'done': done});
      _snack('已提交 set_done($done)，等 watch 推送');
    } catch (e) {
      _snack('写入失败：$e', error: true);
    }
  }

  Future<void> _openCreateDialog() async {
    final schemas = <String>[
      for (final s in (_catalog?['schemas'] as List? ?? const []))
        if (s is Map && s['id'] is String) s['id'] as String,
    ];
    if (schemas.isEmpty) {
      _snack('目录里没有可用的 schema', error: true);
      return;
    }
    var schema = schemas.firstWhere(
      (s) => s.startsWith('lab/'),
      orElse: () => schemas.first,
    );
    final args = TextEditingController(text: '{"title": "新的实验条目"}');
    String? error;
    final created = await showDialog<String>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setLocal) => AlertDialog(
          title: const Text('新建实体'),
          content: SizedBox(
            width: 560,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                DropdownButtonFormField<String>(
                  initialValue: schema,
                  isExpanded: true,
                  decoration: const InputDecoration(
                      labelText: 'schema', border: OutlineInputBorder()),
                  items: [
                    for (final s in schemas)
                      DropdownMenuItem(value: s, child: Text(s)),
                  ],
                  onChanged: (v) {
                    if (v != null) setLocal(() => schema = v);
                  },
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: args,
                  maxLines: 6,
                  style: const TextStyle(fontFamily: 'monospace', fontSize: 12),
                  decoration: const InputDecoration(
                      labelText: 'args（JSON）',
                      border: OutlineInputBorder()),
                ),
                if (error != null) ...[
                  const SizedBox(height: 8),
                  Text(error!, style: const TextStyle(color: Colors.red)),
                ],
              ],
            ),
          ),
          actions: [
            TextButton(
                onPressed: () => Navigator.pop(ctx), child: const Text('取消')),
            FilledButton(
              onPressed: () async {
                try {
                  final parsed = jsonDecode(args.text);
                  if (parsed is! Map) throw const FormatException('args 必须是 JSON 对象');
                  final id = await _backend.createEntity(
                      schema, parsed.cast<String, dynamic>());
                  if (ctx.mounted) Navigator.pop(ctx, id);
                } catch (e) {
                  setLocal(() => error = '$e');
                }
              },
              child: const Text('创建'),
            ),
          ],
        ),
      ),
    );
    args.dispose();
    if (created != null) _snack('已创建 $created');
  }

  @override
  Widget build(BuildContext context) {
    return DefaultTextStyle(
      style: DefaultTextStyle.of(context).style,
      child: Scaffold(
        appBar: AppBar(
          title: const Text('synap web · 实验床'),
          bottom: TabBar(
            controller: _tabs,
            tabs: const [
              Tab(text: '浏览'),
              Tab(text: '查询'),
              Tab(text: '订阅'),
              Tab(text: '目录'),
            ],
          ),
        ),
        body: Column(
          children: [
            _connBar(),
            Expanded(
              child: IndexedStack(
                index: _tabs.index,
                children: [
                  _browseTab(),
                  QueryPane(
                    key: ValueKey('query-${_backend.baseUrl}'),
                    backend: _backend,
                    defaultProjection: _projection ?? 'lab/recent',
                  ),
                  WatchPane(
                    key: ValueKey('watch-${_backend.baseUrl}'),
                    backend: _backend,
                    defaultProjection: _projection ?? 'lab/recent',
                  ),
                  CatalogPane(
                    key: ValueKey('catalog-${_backend.baseUrl}'),
                    backend: _backend,
                    catalog: _catalog,
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _connBar() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _node,
                  style: const TextStyle(fontFamily: 'monospace', fontSize: 13),
                  decoration: const InputDecoration(
                    labelText: '节点 URL',
                    hintText: 'http://127.0.0.1:8795',
                    isDense: true,
                    border: OutlineInputBorder(),
                  ),
                  onSubmitted: (_) => _connect(),
                ),
              ),
              const SizedBox(width: 8),
              FilledButton(onPressed: _connect, child: const Text('连接')),
            ],
          ),
          Row(
            children: [
              Expanded(
                child: Text(
                  _status,
                  style: TextStyle(
                    color: _status.startsWith('连接失败') ? Colors.red : null,
                  ),
                ),
              ),
              if (_windows?.disconnected == true)
                TextButton(
                  onPressed: _windows?.reconnect,
                  child: const Text('重连'),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _browseTab() {
    final windows = _windows;
    final rows = windows?.rows ?? const <WindowRow>[];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
          child: Row(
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
                          // 切标签：丢弃旧请求和旧订阅的迟到结果。
                          if (v == null) return;
                          setState(() => _projection = v);
                          _windows?.switchProjection(v);
                        },
                      ),
              ),
              const SizedBox(width: 8),
              FilledButton.tonalIcon(
                onPressed: _catalog == null ? null : _openCreateDialog,
                icon: const Icon(Icons.add, size: 18),
                label: const Text('新建'),
              ),
              const SizedBox(width: 8),
              // 发起写入的客户端也不手工刷新：刷新只是重订阅，authority 永远是快照。
              OutlinedButton(
                  onPressed: windows?.refresh, child: const Text('刷新')),
            ],
          ),
        ),
        if (windows?.error != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 0),
            child: Text('订阅/读取失败：${windows?.error}',
                style: const TextStyle(color: Colors.red)),
          ),
        const SizedBox(height: 4),
        Expanded(
          child: windows == null || (rows.isEmpty && windows.loading)
              ? const Center(child: Text('空：先确认节点已 serve 且投影名正确'))
              : ListView.builder(
                  controller: _scroll,
                  itemCount: rows.length + (windows.hasMore ? 1 : 0),
                  // 按行 key 保序：快照替换时存活卡片不动，不整页回顶。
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
                        child: Center(
                            child: SizedBox(
                                width: 24,
                                height: 24,
                                child: CircularProgressIndicator())),
                      );
                    }
                    return _rowTile(rows[i]);
                  },
                ),
        ),
      ],
    );
  }

  Widget _rowTile(WindowRow row) {
    final value = row.value;
    if (value is Map) {
      final id = _entityId(value);
      final title = value['title'] ?? value['name'] ?? value['excerpt'] ?? row.key;
      final parts = <String>[
        if (value['kind'] != null) '${value['kind']}',
        if (value['subject'] != null) '${value['subject']}',
        if (value['excerpt'] != null && value['title'] != null)
          '${value['excerpt']}',
      ];
      final done = value['done'];
      return ListTile(
        key: ValueKey<String>(row.key),
        dense: true,
        leading: id != null && done is bool
            ? Checkbox(
                value: done,
                onChanged: (next) => _setDone(id, next ?? false),
              )
            : null,
        title: Text('$title', maxLines: 1, overflow: TextOverflow.ellipsis),
        subtitle: parts.isEmpty
            ? null
            : Text(parts.join(' · '),
                maxLines: 1, overflow: TextOverflow.ellipsis),
        trailing: Tooltip(
          message: row.key,
          child: Text(
            row.key.length <= 12
                ? row.key
                : '…${row.key.substring(row.key.length - 8)}',
            style: const TextStyle(
                fontFamily: 'monospace', fontSize: 11, color: Colors.grey),
          ),
        ),
      );
    }
    return ListTile(
      key: ValueKey<String>(row.key),
      dense: true,
      title: SelectableText('$value',
          style: const TextStyle(fontFamily: 'monospace', fontSize: 12)),
    );
  }
}
