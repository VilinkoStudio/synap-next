import 'dart:async';

import 'package:flutter/material.dart';

import 'backend.dart';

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
  String _status = '未连接';
  List<dynamic> _rows = [];
  List<String> _projections = [];
  String? _projection;
  Timer? _poller;

  @override
  void initState() {
    super.initState();
    _node = TextEditingController(text: widget.nodeUrl);
    _backend = SynapBackend(baseUrl: widget.nodeUrl);
    _connect();
  }

  @override
  void dispose() {
    _poller?.cancel();
    _node.dispose();
    _backend.close();
    super.dispose();
  }

  Future<void> _connect() async {
    _poller?.cancel();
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
      setState(() {
        _status = '已连接：${status['server_name'] ?? status}';
        _projections = projs;
        // 记忆库优先看最近动态，其它库拿第一个可用投影。
        _projection = projs.contains('mem/recent')
            ? 'mem/recent'
            : (projs.isEmpty ? null : projs.first);
      });
      await _load();
      // watch WS 未实现前用轮询顶住：每 5s 重读当前投影一页。
      _poller = Timer.periodic(const Duration(seconds: 5), (_) => _load());
    } catch (e) {
      setState(() => _status = '连接失败：$e');
    }
  }

  Future<void> _load() async {
    final proj = _projection;
    if (proj == null) return;
    try {
      final rows = await _backend.rows(proj, limit: 50);
      if (mounted) setState(() => _rows = rows);
    } catch (e) {
      if (mounted) setState(() => _status = '读取失败：$e');
    }
  }
  @override
  Widget build(BuildContext context) {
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
            Text(_status),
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
                            setState(() => _projection = v);
                            _load();
                          },
                        ),
                ),
                const SizedBox(width: 8),
                OutlinedButton(onPressed: _load, child: const Text('刷新')),
              ],
            ),
            const SizedBox(height: 8),
            Expanded(
              child: _rows.isEmpty
                  ? const Center(child: Text('空：先确认节点已 serve 且投影名正确'))
                  : ListView.builder(
                      itemCount: _rows.length,
                      itemBuilder: (context, i) =>
                          SelectableText('${_rows[i]}'),
                    ),
            ),
          ],
        ),
      ),
    );
  }
}
