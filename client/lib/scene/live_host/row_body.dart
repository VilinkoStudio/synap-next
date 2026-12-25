part of '../live_host_views.dart';

/// 行和卡片里的正文。
///
/// 流里能直接读：完整正文先放开头，按「展开全文」再放完；只有摘录的先如实
/// 显示摘录，按下去才读那一条的全文。平时不为任何一行单独读取。
class _RowBody extends StatefulWidget {
  const _RowBody({
    super.key,
    required this.passage,
    required this.reading,
    required this.host,
    required this.id,
  });

  final _Passage passage;

  /// 供人读完，还是只给几行认一认。
  final bool reading;
  final _ViewHost host;
  final String? id;

  @override
  State<_RowBody> createState() => _RowBodyState();
}

class _RowBodyState extends State<_RowBody> {
  bool _open = false;

  /// 按需读来的全文。行一变就不算数，重新读。
  String? _whole;
  Object? _error;
  int _request = 0;

  Object get _slot => ('body', widget.id);

  @override
  void initState() {
    super.initState();
    // 滚出去再回来还是展开的。
    _open =
        widget.id != null &&
        PageStorage.maybeOf(context)?.readState(context, identifier: _slot) ==
            true;
    if (_open) _load();
  }

  @override
  void didUpdateWidget(_RowBody old) {
    super.didUpdateWidget(old);
    final sameRow =
        old.id == widget.id && identical(old.host.backend, widget.host.backend);
    if (sameRow &&
        old.passage.text == widget.passage.text &&
        old.passage.isBody == widget.passage.isBody) {
      return;
    }
    _request++;
    _whole = null;
    _error = null;
    if (!sameRow) _open = false;
    if (_open) _load();
  }

  Future<void> _load() async {
    final backend = widget.host.backend;
    final id = widget.id;
    if (widget.passage.isBody || backend == null || id == null) return;
    final request = ++_request;
    bool current() => mounted && request == _request;
    _error = null;
    try {
      final entity = await backend.getEntity(id);
      if (!current()) return;
      setState(() {
        _whole = bodyOf(entity);
        if (_whole == null) _error = '这条没有更多正文';
      });
    } catch (error) {
      if (current()) setState(() => _error = '读取全文失败：$error');
    }
  }

  void _toggle() {
    setState(() => _open = !_open);
    PageStorage.maybeOf(context)?.writeState(context, _open, identifier: _slot);
    if (_open && _whole == null) _load();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final passage = widget.passage;
    final style = t.textStyle(SynapTextRole.body);
    if (!widget.reading) {
      return passage.isBody
          ? SynapMarkdownView(
              data: passage.text,
              compact: true,
              maxLines: 4,
              baseStyle: style,
            )
          : Text(
              passage.text,
              maxLines: 4,
              overflow: TextOverflow.ellipsis,
              style: style,
            );
    }
    final whole = passage.isBody ? passage.text : _whole;
    final opening = whole == null ? null : markdownOpening(whole);
    final folded = !_open && opening != null;
    final more = passage.isBody
        ? opening != null
        : widget.id != null && widget.host.backend != null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        if (passage.isBody || (_open && whole != null))
          folded
              ? _Fold(
                  child: SynapMarkdownView(data: opening, baseStyle: style),
                )
              : SynapMarkdownView(data: whole!, baseStyle: style)
        else
          Text(passage.text, style: style),
        if (_open && _error != null)
          Text('$_error', style: t.textStyle(SynapTextRole.caption)),
        if (more)
          SynapButton(
            label: _open ? '收起全文' : '展开全文',
            kind: SynapButtonKind.ghost,
            compact: true,
            onPressed: _toggle,
          ),
      ],
    );
  }
}

/// 限高显示开头，下沿渐隐。
class _Fold extends StatelessWidget {
  const _Fold({required this.child});
  final Widget child;

  @override
  Widget build(BuildContext context) => ShaderMask(
    blendMode: BlendMode.dstIn,
    shaderCallback: (area) => LinearGradient(
      begin: Alignment.topCenter,
      end: Alignment.bottomCenter,
      colors: const [Colors.white, Colors.white, Colors.transparent],
      stops: [0, area.height > 60 ? 1 - 48 / area.height : 1, 1],
    ).createShader(area),
    child: ConstrainedBox(
      constraints: const BoxConstraints(maxHeight: 340),
      child: SingleChildScrollView(
        primary: false,
        physics: const NeverScrollableScrollPhysics(),
        child: child,
      ),
    ),
  );
}
