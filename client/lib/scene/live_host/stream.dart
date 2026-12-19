part of '../live_host_views.dart';

/// Generic mixed stream for a context that publishes labelled projection tabs.
/// The parent supplies remaining bounded height; this widget owns title, tabs
/// and the live window. Tab changes stay on the same page and capture context.
class _SceneStream extends StatefulWidget {
  const _SceneStream({
    super.key,
    required this.host,
    required this.contextId,
    required this.tabs,
    required this.title,
  });

  final _ViewHost host;
  final String contextId;
  final List<dynamic> tabs;
  final String? title;

  @override
  State<_SceneStream> createState() => _SceneStreamState();
}

class _SceneTab {
  const _SceneTab({required this.label, required this.projection});

  final String label;
  final String projection;
}

class _SceneStreamState extends State<_SceneStream>
    with TickerProviderStateMixin {
  static const _latestSlop = 24.0;

  final ScrollController _scroll = ScrollController();
  TabController? _tabs;
  RangeStore? _store;
  List<_SceneTab> _parsed = const [];
  int _index = 0;
  String? _headId;
  bool _awayFromLatest = false;
  bool _preserveOlder = false;
  double _savedOffset = 0;
  double _savedMax = 0;

  List<Object?> get _prefix => [
    {r'$ref': widget.contextId},
  ];

  @override
  void initState() {
    super.initState();
    _parsed = _parseTabs(widget.tabs);
    _bindTabs();
    _scroll.addListener(_onScroll);
    _openStore();
  }

  @override
  void didUpdateWidget(_SceneStream oldWidget) {
    super.didUpdateWidget(oldWidget);
    final nextTabs = _parseTabs(widget.tabs);
    final tabsChanged = !_sameTabs(_parsed, nextTabs);
    final contextChanged =
        oldWidget.contextId != widget.contextId ||
        oldWidget.host.backend != widget.host.backend;
    if (tabsChanged) {
      _parsed = nextTabs;
      if (_index >= _parsed.length) _index = 0;
      _bindTabs();
    }
    if (tabsChanged || contextChanged) {
      _openStore();
    }
  }

  @override
  void dispose() {
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    _tabs?.dispose();
    _closeStore();
    super.dispose();
  }

  List<_SceneTab> _parseTabs(List<dynamic> tabs) {
    return [
      for (final tab in tabs)
        if (tab is Map &&
            tab['label'] is String &&
            (tab['label'] as String).trim().isNotEmpty &&
            tab['projection'] is String &&
            (tab['projection'] as String).isNotEmpty)
          _SceneTab(
            label: (tab['label'] as String).trim(),
            projection: tab['projection'] as String,
          ),
    ];
  }

  bool _sameTabs(List<_SceneTab> a, List<_SceneTab> b) {
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (a[i].label != b[i].label || a[i].projection != b[i].projection) {
        return false;
      }
    }
    return true;
  }

  void _bindTabs() {
    _tabs?.dispose();
    if (_parsed.isEmpty) {
      _tabs = null;
      return;
    }
    _tabs = TabController(
      length: _parsed.length,
      vsync: this,
      initialIndex: _index.clamp(0, _parsed.length - 1),
    );
  }

  void _closeStore() {
    final store = _store;
    if (store == null) return;
    store.removeListener(_onStore);
    store.dispose();
    _store = null;
  }

  void _openStore() {
    _closeStore();
    _headId = null;
    _awayFromLatest = false;
    _preserveOlder = false;
    if (_scroll.hasClients) _scroll.jumpTo(0);
    final backend = widget.host.backend;
    if (backend == null || _parsed.isEmpty) return;
    final tab = _parsed[_index.clamp(0, _parsed.length - 1)];
    _store =
        RangeStore(
            backend: backend,
            projection: tab.projection,
            prefix: _prefix,
          )
          ..addListener(_onStore)
          ..start();
  }

  void _selectTab(int index) {
    if (index == _index || index < 0 || index >= _parsed.length) return;
    setState(() => _index = index);
    _openStore();
  }

  String? _idOf(WindowRow row) {
    final value = row.value;
    if (value is! Map) return null;
    return refIdOf(value['id']);
  }

  List<WindowRow> _keyed(List<WindowRow> rows) {
    return [
      for (final row in rows)
        WindowRow(key: _idOf(row) ?? row.key, value: row.value),
    ];
  }

  bool get _atLatest => !_scroll.hasClients || _scroll.offset <= _latestSlop;

  void _onScroll() {
    final store = _store;
    if (store == null || store.loadingMore || !_scroll.hasClients) return;
    final away = _scroll.offset > _latestSlop;
    if (away != _awayFromLatest) {
      setState(() => _awayFromLatest = away);
    }
    if (store.hasMore && _scroll.position.extentAfter < 600) {
      store.loadMore();
    }
    if (store.canLoadBefore && _scroll.position.extentBefore < 300) {
      store.loadBefore();
    }
  }

  void _onStore() {
    if (!mounted) return;
    final store = _store;
    if (store == null) return;
    final rows = store.rows;
    final head = rows.isEmpty ? null : (_idOf(rows.first) ?? rows.first.key);
    final prepended =
        _headId != null &&
        head != null &&
        head != _headId &&
        rows.any((row) => (_idOf(row) ?? row.key) == _headId);
    if (prepended && !_atLatest && _scroll.hasClients) {
      _preserveOlder = true;
      _savedOffset = _scroll.offset;
      _savedMax = _scroll.position.maxScrollExtent;
    }
    _headId = head;
    setState(() {});
    if (_preserveOlder) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted ||
            !identical(store, _store) ||
            !_preserveOlder ||
            !_scroll.hasClients) {
          return;
        }
        final delta = _scroll.position.maxScrollExtent - _savedMax;
        final next = (_savedOffset + delta).clamp(
          0.0,
          _scroll.position.maxScrollExtent,
        );
        if ((_scroll.offset - next).abs() > 0.5) _scroll.jumpTo(next);
        _preserveOlder = false;
      });
    }
  }

  Future<void> _backToLatest() async {
    final store = _store;
    if (store == null) return;
    if (store.canLoadBefore) store.refresh();
    if (_scroll.hasClients) {
      await _scroll.animateTo(
        0,
        duration: const Duration(milliseconds: 220),
        curve: Curves.easeOut,
      );
    }
    if (mounted) setState(() => _awayFromLatest = false);
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return LayoutBuilder(
      builder: (context, constraints) {
        final hPad = constraints.maxWidth < SynapBreakpoints.padding
            ? 16.0
            : 32.0;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (widget.title case final title?)
              Padding(
                padding: EdgeInsets.fromLTRB(hPad, 20, hPad, 8),
                child: Text(
                  title,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: t.pageTitleStyle,
                ),
              ),
            if (_parsed.isNotEmpty)
              Material(
                color: Colors.transparent,
                child: TabBar(
                  controller: _tabs,
                  isScrollable: true,
                  tabAlignment: TabAlignment.start,
                  padding: EdgeInsets.symmetric(horizontal: hPad - 8),
                  labelColor: t.accent,
                  unselectedLabelColor: t.textSecondary,
                  indicatorColor: t.accent,
                  dividerColor: t.border,
                  onTap: _selectTab,
                  tabs: [for (final tab in _parsed) Tab(text: tab.label)],
                ),
              ),
            Expanded(child: _body(context, hPad)),
          ],
        );
      },
    );
  }

  Widget _body(BuildContext context, double hPad) {
    final t = SynapTokens.of(context);
    if (widget.host.backend == null) {
      return _message(t, '当前没有可用连接，无法读取这条流。');
    }
    if (_parsed.isEmpty) {
      return _message(t, '这条流还没有可切换的分类。');
    }
    final store = _store;
    if (store == null) {
      return _message(t, '正在准备读取…');
    }
    final rows = _keyed(store.rows);
    final error = store.error ?? (store.disconnected ? '连接已断开' : null);
    if (store.loading && rows.isEmpty) {
      return Center(
        child: CircularProgressIndicator(strokeWidth: 2.5, color: t.accent),
      );
    }
    if (error != null && rows.isEmpty) {
      return Center(
        child: Padding(
          padding: EdgeInsets.all(hPad),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                '读取失败：$error',
                textAlign: TextAlign.center,
                style: t.textStyle(SynapTextRole.subtitle),
              ),
              const SizedBox(height: 12),
              SynapButton(
                label: store.disconnected ? '重连' : '重试',
                compact: true,
                onPressed: store.disconnected ? store.reconnect : store.refresh,
              ),
            ],
          ),
        ),
      );
    }
    if (rows.isEmpty) {
      return _message(t, '这里还没有内容。');
    }
    return Stack(
      children: [
        Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (error != null)
              Padding(
                padding: EdgeInsets.fromLTRB(hPad, 8, hPad, 0),
                child: Row(
                  children: [
                    Expanded(
                      child: Text(
                        '同步异常：$error',
                        style: t.textStyle(SynapTextRole.caption),
                      ),
                    ),
                    SynapButton(
                      label: store.disconnected ? '重连' : '重试',
                      compact: true,
                      onPressed: store.disconnected
                          ? store.reconnect
                          : store.refresh,
                    ),
                  ],
                ),
              ),
            Expanded(
              child: _ProjectionRows(
                host: widget.host,
                projection: store.projection,
                storeKey: ObjectKey(store),
                lens: HostLens.row,
                rows: rows,
                controller: _scroll,
                onLoadMore: store.hasMore ? store.loadMore : null,
              ),
            ),
          ],
        ),
        if (_awayFromLatest)
          Positioned(
            right: hPad,
            bottom: 16,
            child: SynapButton(
              label: '回到最新',
              icon: Icons.arrow_upward_rounded,
              compact: true,
              onPressed: _backToLatest,
            ),
          ),
      ],
    );
  }

  Widget _message(SynapTokens t, String text) {
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Text(
          text,
          textAlign: TextAlign.center,
          style: t.textStyle(SynapTextRole.subtitle),
        ),
      ),
    );
  }
}
