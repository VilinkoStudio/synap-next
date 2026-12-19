import 'package:flutter/material.dart';

import '../../backend/live_session.dart';
import '../../backend/synap_backend.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';

/// 只读库统计与客户端往返耗时。打开时复用会话已有目录，手动刷新才重读 catalog。
/// 不写库、不轮询、不展示记录正文。
class StatsPane extends StatefulWidget {
  const StatsPane({super.key, required this.session});

  final LiveSessionController session;

  @override
  State<StatsPane> createState() => _StatsPaneState();
}

class _StatsPaneState extends State<StatsPane> {
  int _generation = 0;
  late (int, SynapBackend?, bool) _connection;
  bool _busy = false;
  _VaultStats? _stats;

  LiveSessionController get _session => widget.session;
  (int, SynapBackend?, bool) get _current =>
      (_session.generation, _session.backend, _session.connecting);

  @override
  void initState() {
    super.initState();
    _session.addListener(_onSession);
    _load();
  }

  @override
  void didUpdateWidget(StatsPane oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.session != widget.session) {
      oldWidget.session.removeListener(_onSession);
      _session.addListener(_onSession);
      _load();
    }
  }

  @override
  void dispose() {
    _session.removeListener(_onSession);
    super.dispose();
  }

  void _onSession() {
    if (_current != _connection) _load();
  }

  Future<void> _load({bool refresh = false}) async {
    if (refresh && _busy) return;
    final generation = ++_generation;
    final session = _session;
    final backend = session.backend;
    _connection = _current;
    setState(() {
      if (!refresh) _stats = null;
      _busy = session.connecting || backend != null;
    });
    if (session.connecting || backend == null) return;
    bool current() =>
        mounted &&
        generation == _generation &&
        session.generation == _connection.$1 &&
        identical(session.backend, backend);

    final status = await _measure(backend.status);
    if (!current()) return;
    final cached = session.catalog;
    final catalog = !refresh && cached != null
        ? _Reading(cached)
        : await _measure(() async {
            await session.refreshCatalog();
            return session.catalog;
          });
    if (!current()) return;
    final probe = await _measure(() async {
      final frame = await backend.read(const {
        'probe': {
          'projection': 'sys/timeline',
          'window': {'kind': 'page', 'limit': 1},
        },
      });
      return _probeRows(frame);
    });
    if (!current()) return;
    setState(() {
      _busy = false;
      _stats = _VaultStats(status, catalog, probe);
    });
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final stats = _stats;
    final remote = _session.mode == BackendMode.remoteHttp;
    final tripLabel = remote ? '客户端往返（含网络）' : '客户端往返（本地 FFI）';
    final error = stats?.error ?? '';
    final failed = error.isNotEmpty;
    final canRefresh = !_busy && _session.backend != null;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(child: Text('当前库', style: t.sectionLabelStyle)),
            SynapButton(
              label: failed ? '重试' : '刷新统计',
              compact: true,
              onPressed: canRefresh ? () => _load(refresh: true) : null,
            ),
          ],
        ),
        const SizedBox(height: 8),
        Text(
          '数量来自上次读取的库目录。刷新会重新统计，较大的库可能需要几秒。',
          style: t.textStyle(SynapTextRole.caption),
        ),
        const SizedBox(height: 12),
        if (!_busy && _session.backend == null)
          Text(
            '尚未连接，请先在「连接与库」中打开一个库。',
            style: t.textStyle(SynapTextRole.caption),
          ),
        if (stats != null) ...[
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              SynapBadge(
                label: stats.connectionLabel,
                tone: stats.connected ? SynapTone.ok : SynapTone.warn,
              ),
              SynapBadge(
                label: remote ? '远端节点' : '本地内核',
                tone: SynapTone.neutral,
              ),
            ],
          ),
          const SizedBox(height: 12),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              SynapMetric(label: '记录', value: stats.entityLabel),
              SynapMetric(label: '数据类型', value: stats.count('schemas')),
              SynapMetric(label: '插件', value: stats.count('plugins')),
              SynapMetric(label: '投影', value: stats.count('projections')),
              SynapMetric(label: '加载问题', value: stats.count('issues')),
            ],
          ),
          const SizedBox(height: 16),
          Text('性能', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          Text(
            '$tripLabel。单次实测，包含客户端处理时间。',
            style: t.textStyle(SynapTextRole.caption),
          ),
          const SizedBox(height: 8),
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(12),
            child: Column(
              children: [
                _StatRow(label: '状态读取', value: stats.status.durationLabel),
                _StatRow(label: '目录读取', value: stats.catalog.durationLabel),
                _StatRow(label: '时间线 1 行', value: stats.probe.durationLabel),
                _StatRow(label: '探测结果', value: stats.probeResultLabel),
              ],
            ),
          ),
          const SizedBox(height: 16),
          Text('库信息', style: t.sectionLabelStyle),
          const SizedBox(height: 8),
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(12),
            child: Column(
              children: [
                _StatRow(label: '库名称', value: stats.serverName),
                _StatRow(label: '服务', value: stats.service),
                _StatRow(label: '保管方式', value: stats.custodyLabel),
                _StatRow(label: '已运行', value: stats.uptimeLabel),
                _StatRow(label: '根摘要', value: stats.rootLabel),
                _StatRow(label: '能力', value: stats.count('traits')),
                _StatRow(label: '视图', value: stats.count('views')),
              ],
            ),
          ),
        ],
        if (failed) ...[
          const SizedBox(height: 12),
          SelectableText(
            error,
            style: t.textStyle(SynapTextRole.caption).copyWith(color: t.danger),
          ),
        ],
        if (_busy) ...[
          const SizedBox(height: 12),
          Text('正在读取…', style: t.textStyle(SynapTextRole.caption)),
        ],
      ],
    );
  }
}

class _StatRow extends StatelessWidget {
  const _StatRow({required this.label, required this.value});

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 5),
      child: LayoutBuilder(
        builder: (context, constraints) {
          final stacked = constraints.maxWidth < 210;
          final valueText = Text(
            value,
            style: t
                .textStyle(SynapTextRole.body)
                .copyWith(fontFeatures: const [FontFeature.tabularFigures()]),
          );
          if (stacked) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(label, style: t.textStyle(SynapTextRole.caption)),
                const SizedBox(height: 2),
                valueText,
              ],
            );
          }
          return Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              SizedBox(
                width: 88,
                child: Text(label, style: t.textStyle(SynapTextRole.caption)),
              ),
              Expanded(child: valueText),
            ],
          );
        },
      ),
    );
  }
}

class _Reading<T> {
  const _Reading(this.value, [this.elapsed]);
  final T? value;
  final Duration? elapsed;

  String get durationLabel {
    if (value == null) return '失败';
    final time = elapsed;
    if (time == null) return '打开时未重测';
    if (time.inMilliseconds == 0) return '<1 ms';
    return '${time.inMilliseconds} ms';
  }
}

Future<_Reading<T>> _measure<T>(Future<T?> Function() read) async {
  final watch = Stopwatch()..start();
  try {
    final value = await read();
    return _Reading(value, watch.elapsed);
  } catch (_) {
    // Errors can contain paths or response bodies. Only show the failed step.
    return _Reading<T>(null);
  }
}

class _VaultStats {
  _VaultStats(this.status, this.catalog, this.probe)
    : entityLabel = _countLabel(_entityCount(catalog.value));

  final _Reading<Map<String, dynamic>> status;
  final _Reading<Map<String, dynamic>> catalog;
  final _Reading<int> probe;
  final String entityLabel;

  bool get connected => status.value != null;
  String get connectionLabel => connected ? '已连接' : '读取失败';
  String get serverName => _text(status.value?['server_name']);
  String get service => _text(status.value?['service']);
  String get custodyLabel => _custody(status.value?['custody']);
  String get uptimeLabel => _uptime(status.value?['uptime_ms']);
  String get rootLabel => _root(status.value?['root']);
  String count(String field) => _countLabel(_listCount(catalog.value?[field]));
  String get probeResultLabel =>
      probe.value == null ? '失败' : '读到 ${probe.value} 行';
  String get error => [
    if (!connected) '状态读取失败',
    if (catalog.value == null) '目录读取失败',
    if (probe.value == null) '时间线探测失败',
  ].join('；');
}

String _countLabel(int? value) => value == null ? '暂无' : '$value';

String _text(Object? value) {
  if (value is String && value.isNotEmpty) return value;
  return '暂无';
}

String _custody(Object? value) {
  return switch (value) {
    'embedded' => '内置密钥',
    'external' => '外部保管',
    String s when s.isNotEmpty => s,
    _ => '暂无',
  };
}

String _uptime(Object? value) {
  if (value is! num) return '暂无';
  final seconds = value.toInt() ~/ 1000;
  if (seconds < 60) return '$seconds 秒';
  final minutes = seconds ~/ 60;
  if (minutes < 60) return '$minutes 分钟';
  final hours = minutes ~/ 60;
  return '$hours 小时 ${minutes % 60} 分钟';
}

String _root(Object? value) {
  if (value is! String || value.isEmpty) return '暂无';
  return value.length <= 8 ? value : value.substring(0, 8);
}

int? _listCount(Object? value) => value is List ? value.length : null;

/// 任一 Schema 缺少 `entities` 时返回 null，避免把缺失当成 0 或做成部分和。
int? _entityCount(Map<String, dynamic>? catalog) {
  final schemas = catalog?['schemas'];
  if (schemas is! List) return null;
  var total = 0;
  for (final item in schemas) {
    if (item is! Map) return null;
    final count = item['entities'];
    if (count is! int || count < 0) return null;
    total += count;
  }
  return total;
}

int? _probeRows(Map<String, dynamic>? frame) {
  final results = frame?['results'];
  if (results is! Map) return null;
  final probe = results['probe'];
  if (probe is Map && probe['rows'] is List) {
    return (probe['rows'] as List).length;
  }
  return null;
}
