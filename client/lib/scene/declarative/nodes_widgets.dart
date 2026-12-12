part of '../declarative_view.dart';

class _SectionBlock extends StatefulWidget {
  const _SectionBlock({
    required this.title,
    required this.collapsible,
    required this.child,
  });

  final String title;
  final bool collapsible;
  final Widget child;

  @override
  State<_SectionBlock> createState() => _SectionBlockState();
}

class _SectionBlockState extends State<_SectionBlock> {
  bool _expanded = true;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final header = Row(
      children: [
        if (widget.title.isNotEmpty) ...[
          Expanded(
            child: Text(
              widget.title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: t.sectionLabelStyle,
            ),
          ),
          if (widget.collapsible)
            Icon(
              _expanded
                  ? Icons.keyboard_arrow_down_rounded
                  : Icons.keyboard_arrow_right_rounded,
              size: 17,
              color: t.textMuted,
            ),
        ],
      ],
    );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        if (widget.title.isNotEmpty)
          widget.collapsible
              ? MouseRegion(
                  cursor: SystemMouseCursors.click,
                  child: GestureDetector(
                    onTap: () => setState(() => _expanded = !_expanded),
                    child: header,
                  ),
                )
              : header,
        if (widget.title.isNotEmpty && (_expanded || !widget.collapsible))
          SizedBox(height: t.gap(SynapGap.xs)),
        if (_expanded || !widget.collapsible) widget.child,
      ],
    );
  }
}

class _SparklinePainter extends CustomPainter {
  _SparklinePainter(this.points, this.color);

  final List<double> points;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    if (points.length < 2 || size.width <= 0 || size.height <= 0) return;
    var minV = points.first;
    var maxV = points.first;
    for (final value in points) {
      minV = math.min(minV, value);
      maxV = math.max(maxV, value);
    }
    final span = maxV - minV == 0 ? 1.0 : maxV - minV;
    final path = Path();
    for (var i = 0; i < points.length; i++) {
      final x = size.width * i / (points.length - 1);
      final y =
          size.height -
          (points[i] - minV) / span * (size.height * 0.86) -
          size.height * 0.07;
      if (i == 0) {
        path.moveTo(x, y);
      } else {
        path.lineTo(x, y);
      }
    }
    canvas.drawPath(
      path,
      Paint()
        ..color = color
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.8
        ..strokeCap = StrokeCap.round
        ..strokeJoin = StrokeJoin.round
        ..isAntiAlias = true,
    );
  }

  @override
  bool shouldRepaint(covariant _SparklinePainter oldDelegate) => true;
}

class _BarChartPainter extends CustomPainter {
  _BarChartPainter(this.values, this.color);

  final List<double> values;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    if (values.isEmpty || size.width <= 0 || size.height <= 0) return;
    var peak = 0.0;
    for (final value in values) {
      peak = math.max(peak, value.abs());
    }
    if (peak == 0) peak = 1;
    final slot = size.width / values.length;
    final barWidth = math.min(slot * 0.62, 18.0);
    final paint = Paint()..color = color.withValues(alpha: 0.85);
    for (var i = 0; i < values.length; i++) {
      final height = values[i].abs() / peak * (size.height * 0.88);
      final left = slot * i + (slot - barWidth) / 2;
      final rect = Rect.fromLTWH(
        left,
        size.height - height,
        barWidth,
        math.max(height, 1.5),
      );
      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, const Radius.circular(2)),
        paint,
      );
    }
  }

  @override
  bool shouldRepaint(covariant _BarChartPainter oldDelegate) => true;
}
