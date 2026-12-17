import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:web_socket_channel/web_socket_channel.dart';

import '../backend/http_backend.dart';
import '../backend/synap_backend.dart';

const _mono = TextStyle(fontFamily: 'monospace', fontSize: 12);

/// 查询控制台与订阅检查器共用的默认查询组。
String defaultQueryText(String projection, {int limit = 5}) => '''{
  "main": {
    "projection": "$projection",
    "direction": "forward",
    "window": { "kind": "page", "limit": $limit }
  }
}''';

String _pretty(Object? value) =>
    const JsonEncoder.withIndent('  ').convert(value);

/// 一次性的 `POST /v1/read`：整组同快照、`snapshot`/`definition`/`next` 原样看。
class QueryPane extends StatefulWidget {
  const QueryPane({
    super.key,
    required this.backend,
    required this.defaultProjection,
  });

  final SynapBackend backend;
  final String defaultProjection;

  @override
  State<QueryPane> createState() => _QueryPaneState();
}

class _QueryPaneState extends State<QueryPane> {
  late final TextEditingController _input;
  String? _result;
  String? _error;
  int? _ms;
  bool _running = false;

  @override
  void initState() {
    super.initState();
    _input = TextEditingController(text: defaultQueryText(widget.defaultProjection));
  }

  @override
  void dispose() {
    _input.dispose();
    super.dispose();
  }

  Future<void> _run() async {
    final sw = Stopwatch()..start();
    setState(() => _running = true);
    try {
      final parsed = jsonDecode(_input.text);
      if (parsed is! Map) throw const FormatException('queries 必须是 JSON 对象');
      final out = await widget.backend.read(parsed.cast<String, dynamic>());
      sw.stop();
      if (!mounted) return;
      setState(() {
        _running = false;
        _result = _pretty(out);
        _error = null;
        _ms = sw.elapsedMilliseconds;
      });
    } catch (e) {
      sw.stop();
      if (!mounted) return;
      setState(() {
        _running = false;
        _result = null;
        _error = '$e';
        _ms = sw.elapsedMilliseconds;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              const Text('POST /v1/read · 查询组'),
              const Spacer(),
              if (_ms != null)
                Text('$_ms ms', style: TextStyle(color: Colors.grey.shade600)),
              const SizedBox(width: 8),
              FilledButton(
                onPressed: _running ? null : _run,
                child: Text(_running ? '执行中…' : '执行'),
              ),
            ],
          ),
          const SizedBox(height: 8),
          Expanded(
            flex: 2,
            child: TextField(
              controller: _input,
              maxLines: null,
              expands: true,
              textAlignVertical: TextAlignVertical.top,
              style: _mono,
              decoration: const InputDecoration(
                border: OutlineInputBorder(),
                labelText: 'queries（JSON）',
              ),
            ),
          ),
          const SizedBox(height: 8),
          if (_error != null)
            Text('读取失败：$_error', style: const TextStyle(color: Colors.red)),
          Expanded(
            flex: 3,
            child: Container(
              width: double.infinity,
              padding: const EdgeInsets.all(12),
              decoration: BoxDecoration(
                border: Border.all(color: Colors.grey.shade300),
                borderRadius: BorderRadius.circular(4),
              ),
              child: SingleChildScrollView(
                child: SelectableText(
                  _result ?? '结果会显示在这里',
                  style: _mono,
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _Frame {
  _Frame(this.header, this.body);
  final String header;
  final String body;
}

/// `WS /v1/watch` 的显微镜：手工订阅、看首帧与后续帧、看错误码。
class WatchPane extends StatefulWidget {
  const WatchPane({
    super.key,
    required this.backend,
    required this.defaultProjection,
  });

  final HttpBackend backend;
  final String defaultProjection;

  @override
  State<WatchPane> createState() => _WatchPaneState();
}

class _WatchPaneState extends State<WatchPane> {
  late final TextEditingController _input;
  WebSocketChannel? _ws;
  StreamSubscription? _sub;
  final List<_Frame> _frames = [];
  bool _connected = false;
  bool _waitingSubscribe = false;
  final String _subId = 'ui-1';

  @override
  void initState() {
    super.initState();
    _input = TextEditingController(
      text: defaultQueryText(widget.defaultProjection, limit: 5),
    );
  }

  @override
  void didUpdateWidget(covariant WatchPane oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.backend.baseUrl != widget.backend.baseUrl) _close();
  }

  @override
  void dispose() {
    _close();
    _input.dispose();
    super.dispose();
  }

  void _close() {
    try {
      _sub?.cancel();
    } catch (_) {}
    try {
      _ws?.sink.close();
    } catch (_) {}
    _sub = null;
    _ws = null;
    _frames.clear();
    _connected = false;
    _waitingSubscribe = false;
  }

  void _connect() {
    try {
      _sub?.cancel();
    } catch (_) {}
    try {
      _ws?.sink.close();
    } catch (_) {}
    _sub = null;
    final ws = WebSocketChannel.connect(Uri.parse(widget.backend.watchUrl));
    _ws = ws;
    _sub = ws.stream.listen(
      (event) {
        if (!mounted) return;
        final data = event is String ? event : event.toString();
        setState(() => _connected = true);
        _log(data);
      },
      onError: (_) {
        if (!mounted) return;
        setState(() => _connected = false);
      },
      onDone: () {
        if (!mounted) return;
        setState(() => _connected = false);
      },
      cancelOnError: false,
    );
    ws.ready.then((_) {
      if (!mounted) return;
      setState(() => _connected = true);
      if (_waitingSubscribe) {
        _waitingSubscribe = false;
        _sendSubscribe();
      }
    }, onError: (_) {
      if (!mounted) return;
      setState(() => _connected = false);
    });
  }

  void _subscribe() {
    if (_ws == null) {
      _waitingSubscribe = true;
      _connect();
      return;
    }
    _sendSubscribe();
  }

  void _sendSubscribe() {
    Map<String, dynamic> queries;
    try {
      final parsed = jsonDecode(_input.text);
      if (parsed is! Map) throw const FormatException('queries 必须是 JSON 对象');
      queries = parsed.cast<String, dynamic>();
    } catch (e) {
      _logText('输入错误：$e');
      return;
    }
    _ws?.sink.add(jsonEncode({'type': 'subscribe', 'id': _subId, 'queries': queries}));
  }

  void _logText(String text) {
    if (!mounted) return;
    setState(() => _frames.add(_Frame(text, '')));
  }

  void _log(String raw) {
    Map<String, dynamic>? msg;
    try {
      final parsed = jsonDecode(raw);
      if (parsed is Map) msg = parsed.cast<String, dynamic>();
    } catch (_) {}
    final now = DateTime.now();
    final ts = '${now.hour.toString().padLeft(2, '0')}:'
        '${now.minute.toString().padLeft(2, '0')}:'
        '${now.second.toString().padLeft(2, '0')}.'
        '${now.millisecond.toString().padLeft(3, '0')}';
    String header;
    if (msg == null) {
      header = '$ts 非 JSON 帧';
    } else {
      final type = msg['type'] ?? '?';
      final id = msg['id'] ?? '-';
      if (type == 'error') {
        final err = msg['error'];
        final code = err is Map ? err['code'] : '?';
        final message = err is Map ? err['message'] : '';
        header = '$ts type=error id=$id code=$code $message';
      } else if (type == 'snapshot') {
        final results = msg['results'];
        final parts = <String>[];
        if (results is Map) {
          for (final entry in results.entries) {
            final v = entry.value;
            final rows = v is Map ? (v['rows'] as List?)?.length : null;
            final next = v is Map ? v['next'] : null;
            parts.add('${entry.key}: ${rows ?? '?'} rows'
                '${next != null ? ' next' : ''}');
          }
        }
        header = '$ts type=snapshot id=$id ${parts.join(' · ')}';
      } else {
        header = '$ts type=$type id=$id';
      }
    }
    if (!mounted) return;
    setState(() {
      _frames.add(_Frame(header, msg == null ? raw : _pretty(msg)));
      if (_frames.length > 200) _frames.removeRange(0, _frames.length - 200);
    });
  }

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              const Text('WS /v1/watch · 订阅检查器'),
              const SizedBox(width: 12),
              Icon(
                _connected ? Icons.link : Icons.link_off,
                size: 16,
                color: _connected ? Colors.green : Colors.grey,
              ),
              Text(_connected ? ' 已连接' : ' 未连接'),
              const Spacer(),
              OutlinedButton(onPressed: _subscribe, child: const Text('订阅')),
              const SizedBox(width: 8),
              OutlinedButton(
                onPressed: _connected
                    ? () => _ws?.sink.add(
                        jsonEncode({'type': 'unsubscribe', 'id': _subId}))
                    : null,
                child: const Text('取消'),
              ),
              const SizedBox(width: 8),
              OutlinedButton(
                onPressed: _connected
                    ? () => setState(_close)
                    : null,
                child: const Text('断开'),
              ),
            ],
          ),
          const SizedBox(height: 8),
          Expanded(
            flex: 2,
            child: TextField(
              controller: _input,
              maxLines: null,
              expands: true,
              textAlignVertical: TextAlignVertical.top,
              style: _mono,
              decoration: const InputDecoration(
                border: OutlineInputBorder(),
                labelText: 'subscribe.queries（JSON）',
              ),
            ),
          ),
          const SizedBox(height: 8),
          Expanded(
            flex: 3,
            child: Container(
              width: double.infinity,
              padding: const EdgeInsets.all(8),
              decoration: BoxDecoration(
                border: Border.all(color: Colors.grey.shade300),
                borderRadius: BorderRadius.circular(4),
              ),
              child: _frames.isEmpty
                  ? const Center(child: Text('订阅后，首帧与后续帧会按到达顺序记录在这里'))
                  : ListView.separated(
                      itemCount: _frames.length,
                      separatorBuilder: (_, _) => const Divider(height: 12),
                      itemBuilder: (context, i) {
                        final frame = _frames[i];
                        return Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            SelectableText(
                              frame.header,
                              style: _mono.copyWith(fontWeight: FontWeight.bold),
                            ),
                            if (frame.body.isNotEmpty)
                              SelectableText(frame.body, style: _mono),
                          ],
                        );
                      },
                    ),
            ),
          ),
        ],
      ),
    );
  }
}

/// 元数据目录：插件、Schema、Trait、投影，点开看按需详情（007 §1.5）。
class CatalogPane extends StatefulWidget {
  const CatalogPane({
    super.key,
    required this.backend,
    required this.catalog,
  });

  final HttpBackend backend;
  final Map<String, dynamic>? catalog;

  @override
  State<CatalogPane> createState() => _CatalogPaneState();
}

class _CatalogPaneState extends State<CatalogPane> {
  final Map<String, Future<Map<String, dynamic>>> _futures = {};

  @override
  void didUpdateWidget(covariant CatalogPane oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.backend.baseUrl != widget.backend.baseUrl) _futures.clear();
  }

  Future<Map<String, dynamic>> _detail(String kind, String id) {
    return _futures.putIfAbsent('$kind:$id', () {
      switch (kind) {
        case 'schemas':
          return widget.backend.schemaInfo(id);
        case 'traits':
          return widget.backend.traitInfo(id);
        default:
          return widget.backend.projectionInfo(id);
      }
    });
  }

  Future<void> _showDetail(String kind, String id) {
    return showDialog<void>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('$kind · $id'),
        content: SizedBox(
          width: 720,
          height: 480,
          child: FutureBuilder<Map<String, dynamic>>(
            future: _detail(kind, id),
            builder: (ctx, snap) {
              if (snap.hasError) {
                return Text('读取失败：${snap.error}',
                    style: const TextStyle(color: Colors.red));
              }
              if (!snap.hasData) {
                return const Center(child: CircularProgressIndicator());
              }
              return SingleChildScrollView(
                child: SelectableText(_pretty(snap.data), style: _mono),
              );
            },
          ),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('关闭')),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final catalog = widget.catalog;
    if (catalog == null) {
      return const Center(child: Text('先连接节点'));
    }
    final projections = catalog['projections'] as List? ?? const [];
    final schemas = catalog['schemas'] as List? ?? const [];
    final traits = catalog['traits'] as List? ?? const [];
    final plugins = catalog['plugins'] as List? ?? const [];

    Widget section(String title) => Padding(
          padding: const EdgeInsets.fromLTRB(16, 16, 16, 4),
          child: Text(title,
              style: Theme.of(context)
                  .textTheme
                  .titleSmall
                  ?.copyWith(color: Colors.grey.shade700)),
        );
    Widget tile(String kind, String id, String subtitle) => ListTile(
          dense: true,
          title: Text(id, style: _mono),
          subtitle: subtitle.isEmpty ? null : Text(subtitle),
          trailing: const Icon(Icons.chevron_right, size: 18),
          onTap: () => _showDetail(kind, id),
        );

    return ListView(
      children: [
        section('投影（${projections.length}）'),
        for (final p in projections)
          if (p is Map && p['name'] is String)
            tile('projections', p['name'] as String,
                'from ${p['from'] ?? '?'}'),
        section('Schema（${schemas.length}）'),
        for (final s in schemas)
          if (s is Map && s['id'] is String)
            tile('schemas', s['id'] as String,
                '${s['entities'] ?? 0} entities · ${(s['traits'] as List?)?.length ?? 0} traits'),
        section('Trait（${traits.length}）'),
        for (final t in traits)
          if (t is Map && t['id'] is String)
            tile('traits', t['id'] as String, '${t['doc'] ?? ''}'),
        section('插件（${plugins.length}）'),
        for (final p in plugins)
          if (p is Map && p['id'] is String)
            ListTile(
              dense: true,
              title: Text(p['id'] as String, style: _mono),
              subtitle: Text('${p['version'] ?? ''}'),
            ),
        const SizedBox(height: 16),
      ],
    );
  }
}
