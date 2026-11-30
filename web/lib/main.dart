import 'package:flutter/material.dart';

import 'backend.dart';
import 'window_controller.dart';

/// Web 薄客户端入口：常驻远端连接，无本地库、无 wasm 后端。
///
/// 启动：`flutter run -d chrome --dart-define=SYNAP_NODE_URL=http://127.0.0.1:8790`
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

class _HomePageState extends State<HomePage> {
  late final TextEditingController _node;
  late SynapBackend _backend;
  WindowController? _windows;
  final ScrollController _scroll = ScrollController();
  String _status = '未连接';
  List<String> _projections = [];
  String? _projection;

  @override
  void initState() {
    super.initState();
    _node = TextEditingController(text: widget.nodeUrl);
    _backend = SynapBackend(baseUrl: widget.nodeUrl);
    _scroll.addListener(_onScroll);
    _connect();
  }

  @override
  void dispose() {
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    _windows?.dispose();
    _node.dispose();
    _backend.close();
    super.dispose();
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
    _windows?.dispose();
    _windows = null;
    _backend.close();
    _backend = SynapBackend(baseUrl: _node.text.trim());
    try {
      final status = await _backend.status();
      final described = await _backend.describe();
      final projs = <String>[];
      for (final p in (described['projections'] as List? ?? const [])) {
        if (p is Map && p['name'] is String) projs.add(p['name'] as String);
        if (p is String) projs.add(p);
      }
      projs.sort();
      if (!mounted) return;
      final proj = projs.contains('mem/recent')
          ? 'mem/recent'
          : (projs.isEmpty ? null : projs.first);
      WindowController? controller;
      if (proj != null) {
        controller = WindowController(backend: _backend, projection: proj);
        controller.addListener(_onWindows);
      }
      setState(() {
        _status = '已连接：${status['server_name'] ?? status}';
        _projections = projs;
        // 记忆库优先看最近动态，其它库拿第一个可用投影。
        _projection = proj;
        _windows?.removeListener(_onWindows);
        _windows = controller;
      });
      controller?.start();
    } catch (e) {
      if (mounted) setState(() => _status = '连接失败：$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final windows = _windows;
    final rows = windows?.rows ?? const [];
    return Scaffold(
      appBar: AppBar(title: const Text('synap web · 薄客户端')),
      body: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(
                  child: TextField(
                    controller: _node,
                    decoration: const InputDecoration(
                      labelText: '节点 URL',
                      hintText: 'http://127.0.0.1:8790',
                    ),
                    onSubmitted: (_) => _connect(),
                  ),
                ),
                const SizedBox(width: 8),
                FilledButton(onPressed: _connect, child: const Text('连接')),
              ],
            ),
            const SizedBox(height: 8),
            Row(
              children: [
                Expanded(child: Text(_status)),
                if (windows?.disconnected == true)
                  OutlinedButton(
                    onPressed: windows?.reconnect,
                    child: const Text('重连'),
                  ),
              ],
            ),
            if (windows?.error != null)
              Text('订阅/读取失败：${windows?.error}',
                  style: const TextStyle(color: Colors.red)),
            const SizedBox(height: 8),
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
                            // 切标签：丢弃旧请求和旧订阅的迟到结果。
                            if (v == null) return;
                            setState(() => _projection = v);
                            _windows?.switchProjection(v);
                          },
                        ),
                ),
                const SizedBox(width: 8),
                // 发起写入的客户端也不手工刷新：刷新只是重订阅， authority 永远是快照。
                OutlinedButton(
                    onPressed: windows?.refresh, child: const Text('刷新')),
              ],
            ),
            const SizedBox(height: 8),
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
                        final row = rows[i];
                        return SelectableText('${row.value}',
                            key: ValueKey<String>(row.key));
                      },
                    ),
            ),
          ],
        ),
      ),
    );
  }
}
