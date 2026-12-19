import 'package:flutter/material.dart';

import '../../backend/live_session.dart';
import '../../backend/synap_backend.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import 'settings_group.dart';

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

    if (!_busy && _session.backend == null) {
      return const SettingsNoticeBanner(
        icon: Icons.link_off_rounded,
        text: '尚未连接，请先在「工作区」中打开一个库。',
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // 顶部当前库状态卡片
        SettingsGroupCard(
          header: SettingsCardHeader(
            icon: remote ? Icons.dns_outlined : Icons.storage_rounded,
            iconActive: stats?.connected == true,
            iconTone: stats == null
                ? null
                : stats.connected
                ? SynapTone.ok
                : SynapTone.warn,
            title: stats?.serverName ?? '当前库',
            subtitle: stats != null
                ? stats.service
                : _busy
                ? '正在读取…'
                : '等待连接',
            badge: stats == null
                ? null
                : SynapBadge(
                    label: stats.connectionLabel,
                    tone: stats.connected ? SynapTone.ok : SynapTone.warn,
                  ),
            trailing: SynapButton(
              label: failed ? '重试' : '刷新统计',
              icon: failed ? Icons.refresh_rounded : Icons.sync_rounded,
              compact: true,
              onPressed: canRefresh ? () => _load(refresh: true) : null,
            ),
          ),
          showProgress: _busy,
          children: [
            if (stats != null)
              Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 14,
                  vertical: 9,
                ),
                child: Wrap(
                  spacing: 6,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    SynapBadge(
                      label: remote ? '远端节点' : '本地内核',
                      tone: SynapTone.neutral,
                    ),
                    if (_busy)
                      Text('正在读取…', style: t.textStyle(SynapTextRole.caption))
                    else
                      Text(
                        '计数来自上次读取的库目录，刷新会重新统计。',
                        style: t
                            .textStyle(SynapTextRole.caption)
                            .copyWith(fontSize: 11.5),
                      ),
                  ],
                ),
              ),
          ],
        ),
        if (failed) ...[
          const SizedBox(height: 12),
          SettingsNoticeBanner(
            icon: Icons.error_outline_rounded,
            text: error,
            tone: SynapTone.danger,
            selectable: true,
          ),
        ],
        if (stats != null) ...[
          const SizedBox(height: 14),
          _MetricsGrid(stats: stats),
          const SizedBox(height: 14),
          // 性能卡片
          SettingsGroupCard(
            header: SettingsCardHeader(
              icon: Icons.speed_rounded,
              title: '性能',
              subtitle: '$tripLabel · 单次实测，含客户端处理时间',
            ),
            children: [
              SettingsKvRow(
                label: '状态读取',
                value: stats.status.durationLabel,
                monospace: stats.status.elapsed != null,
                valueColor: _durationColor(t, stats.status),
              ),
              SettingsKvRow(
                label: '目录读取',
                value: stats.catalog.durationLabel,
                monospace: stats.catalog.elapsed != null,
                valueColor: _durationColor(t, stats.catalog),
              ),
              SettingsKvRow(
                label: '时间线 1 行',
                value: stats.probe.durationLabel,
                monospace: stats.probe.elapsed != null,
                valueColor: _durationColor(t, stats.probe),
              ),
              SettingsKvRow(
                label: '探测结果',
                value: stats.probeResultLabel,
                valueColor: stats.probe.value == null ? t.danger : null,
              ),
            ],
          ),
          const SizedBox(height: 14),
          // 库信息卡片
          SettingsGroupCard(
            header: const SettingsCardHeader(
              icon: Icons.info_outline_rounded,
              title: '库信息',
            ),
            footer: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 9),
              child: Text(
                '数据库大小是当前打开的卷文件在磁盘上的字节数，含卷头和密封页槽，不含备份，也不扫描库内容。',
                style: t
                    .textStyle(SynapTextRole.caption)
                    .copyWith(fontSize: 11.5, height: 1.4),
              ),
            ),
            children: [
              SettingsKvRow(label: '数据库大小', value: stats.volumeLabel),
              SettingsKvRow(label: '保管方式', value: stats.custodyLabel),
              SettingsKvRow(label: '已运行', value: stats.uptimeLabel),
              SettingsKvRow(
                label: '根摘要',
                value: stats.rootLabel,
                monospace: true,
              ),
              SettingsKvRow(label: '能力', value: stats.count('traits')),
              SettingsKvRow(label: '视图', value: stats.count('views')),
            ],
          ),
        ],
      ],
    );
  }

  Color? _durationColor(SynapTokens t, _Reading<dynamic> reading) {
    if (reading.value == null) return t.danger;
    final ms = reading.elapsed?.inMilliseconds;
    if (ms == null) return t.textMuted;
    if (ms < 50) return t.ok;
    if (ms < 300) return t.accent;
    return t.warn;
  }
}

class _MetricsGrid extends StatelessWidget {
  const _MetricsGrid({required this.stats});
  final _VaultStats stats;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final items = [
      (label: '记录', value: stats.entityLabel, highlight: true, warn: false),
      (
        label: '数据类型',
        value: stats.count('schemas'),
        highlight: false,
        warn: false,
      ),
      (
        label: '插件',
        value: stats.count('plugins'),
        highlight: false,
        warn: false,
      ),
      (
        label: '投影',
        value: stats.count('projections'),
        highlight: false,
        warn: false,
      ),
      (
        label: '加载问题',
        value: stats.count('issues'),
        highlight: false,
        warn: stats.issueCount > 0,
      ),
    ];

    return LayoutBuilder(
      builder: (context, constraints) {
        const spacing = 8.0;
        final cols = constraints.maxWidth < 340
            ? 2
            : constraints.maxWidth < 460
            ? 3
            : 5;
        final width = (constraints.maxWidth - spacing * (cols - 1)) / cols;
        return Wrap(
          spacing: spacing,
          runSpacing: spacing,
          children: [
            for (final item in items)
              SizedBox(
                width: width,
                child: SynapSurface(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 10,
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        item.label,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: t
                            .textStyle(SynapTextRole.caption)
                            .copyWith(fontSize: 11.5),
                      ),
                      const SizedBox(height: 4),
                      Text(
                        item.value,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: item.highlight ? 19 : 17,
                          fontWeight: FontWeight.w700,
                          color: item.warn
                              ? t.warn
                              : item.highlight
                              ? t.accent
                              : t.textPrimary,
                          fontFeatures: const [FontFeature.tabularFigures()],
                        ),
                      ),
                    ],
                  ),
                ),
              ),
          ],
        );
      },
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
  String get volumeLabel => _volumeBytes(status.value?['volume_bytes']);
  String get uptimeLabel => _uptime(status.value?['uptime_ms']);
  String get rootLabel => _root(status.value?['root']);
  int get issueCount => _listCount(catalog.value?['issues']) ?? 0;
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

/// 缺字段、非整数或负数都视为未提供，避免旧节点或缺测被显示成 0。
String _volumeBytes(Object? value) {
  final bytes = _nonNegativeInt(value);
  if (bytes == null) return '未提供';
  const kib = 1024;
  const mib = kib * 1024;
  const gib = mib * 1024;
  if (bytes < mib) return '${_unit(bytes / kib)} KiB';
  if (bytes < gib) return '${_unit(bytes / mib)} MiB';
  return '${_unit(bytes / gib)} GiB';
}

int? _nonNegativeInt(Object? value) {
  if (value is int) return value < 0 ? null : value;
  if (value is num) {
    if (value.isNaN || value.isInfinite) return null;
    final asInt = value.toInt();
    if (asInt < 0 || asInt != value) return null;
    return asInt;
  }
  return null;
}

String _unit(double value) {
  final rounded = (value * 10).round() / 10;
  if (rounded == rounded.roundToDouble()) return '${rounded.toInt()}';
  return rounded.toStringAsFixed(1);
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
