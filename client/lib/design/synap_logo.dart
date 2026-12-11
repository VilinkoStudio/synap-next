import 'package:flutter/widgets.dart';

import 'synap_tokens.dart';

/// Synap 官方参数化三模块标志（源自 `design/output/synap-mark-*.svg`）。
///
/// 纯 Flutter `CustomPainter` 矢量绘制，零外部 SVG 依赖、任意 DPI 锐利：
/// - `size <= 32` 自动采用 micro 光学加宽缝隙版本（`synap-mark-micro-color.svg`）；
/// - `size > 32` 采用标准版本（`synap-mark-color.svg` / `synap-mark-dark.svg`）；
/// - 自动随当前明暗主题切换官方配色。
class SynapLogoMark extends StatelessWidget {
  const SynapLogoMark({
    super.key,
    this.size = 24,
    this.brightness,
  });

  final double size;
  final Brightness? brightness;

  @override
  Widget build(BuildContext context) {
    final dark = (brightness ?? SynapTokens.of(context).brightness) ==
        Brightness.dark;
    return SizedBox(
      width: size,
      height: size,
      child: CustomPaint(
        painter: _SynapLogoPainter(
          dark: dark,
          useMicro: size <= 32,
        ),
      ),
    );
  }
}

class _SynapLogoPainter extends CustomPainter {
  const _SynapLogoPainter({required this.dark, required this.useMicro});

  final bool dark;
  final bool useMicro;

  @override
  void paint(Canvas canvas, Size size) {
    final bottomColor = dark ? const Color(0xFF64748B) : const Color(0xFF4B5C75);
    final rightColor = dark ? const Color(0xFF3B82F6) : const Color(0xFF2563EB);
    final topLeftColor =
        dark ? const Color(0xFFE2E8F0) : const Color(0xFF0B1626);

    canvas.save();
    if (useMicro) {
      final scale = size.width / 64.0;
      canvas.scale(scale, size.height / 64.0);
      _paintMicro(canvas, bottomColor, rightColor, topLeftColor);
    } else {
      final scale = size.width / 512.0;
      canvas.scale(scale, size.height / 512.0);
      _paintStandard(canvas, bottomColor, rightColor, topLeftColor);
    }
    canvas.restore();
  }

  void _paintMicro(
    Canvas canvas,
    Color bottomColor,
    Color rightColor,
    Color topLeftColor,
  ) {
    final bottom = Path()
      ..moveTo(29.747, 58.859)
      ..arcToPoint(const Offset(34.253, 58.859),
          radius: const Radius.circular(4.506), clockwise: false)
      ..lineTo(45.664, 52.271)
      ..arcToPoint(const Offset(46.439, 50.93),
          radius: const Radius.circular(1.549), clockwise: false)
      ..lineTo(46.439, 43.425)
      ..arcToPoint(const Offset(45.664, 42.084),
          radius: const Radius.circular(1.549), clockwise: false)
      ..lineTo(39.376, 38.454)
      ..arcToPoint(const Offset(37.405, 38.454),
          radius: const Radius.circular(1.971), clockwise: false)
      ..lineTo(32.986, 41.005)
      ..arcToPoint(const Offset(31.014, 41.005),
          radius: const Radius.circular(1.971), clockwise: true)
      ..lineTo(26.595, 38.454)
      ..arcToPoint(const Offset(24.624, 38.454),
          radius: const Radius.circular(1.971), clockwise: false)
      ..lineTo(16.435, 43.181)
      ..arcToPoint(const Offset(14.886, 43.181),
          radius: const Radius.circular(1.549), clockwise: true)
      ..lineTo(9.091, 39.836)
      ..arcToPoint(const Offset(7.613, 40.689),
          radius: const Radius.circular(0.986), clockwise: false)
      ..lineTo(7.613, 43.479)
      ..arcToPoint(const Offset(9.866, 47.381),
          radius: const Radius.circular(4.506), clockwise: false)
      ..close();

    final right = Path()
      ..moveTo(56.387, 20.521)
      ..arcToPoint(const Offset(54.134, 16.619),
          radius: const Radius.circular(4.506), clockwise: false)
      ..lineTo(42.723, 10.031)
      ..arcToPoint(const Offset(41.174, 10.031),
          radius: const Radius.circular(1.549), clockwise: false)
      ..lineTo(34.675, 13.783)
      ..arcToPoint(const Offset(33.901, 15.124),
          radius: const Radius.circular(1.549), clockwise: false)
      ..lineTo(33.901, 22.385)
      ..arcToPoint(const Offset(34.886, 24.092),
          radius: const Radius.circular(1.971), clockwise: false)
      ..lineTo(39.306, 26.644)
      ..arcToPoint(const Offset(40.292, 28.351),
          radius: const Radius.circular(1.971), clockwise: true)
      ..lineTo(40.292, 33.454)
      ..arcToPoint(const Offset(41.277, 35.161),
          radius: const Radius.circular(1.971), clockwise: false)
      ..lineTo(49.466, 39.889)
      ..arcToPoint(const Offset(50.24, 41.23),
          radius: const Radius.circular(1.549), clockwise: true)
      ..lineTo(50.24, 47.922)
      ..arcToPoint(const Offset(51.719, 48.775),
          radius: const Radius.circular(0.986), clockwise: false)
      ..lineTo(54.134, 47.381)
      ..arcToPoint(const Offset(56.387, 43.479),
          radius: const Radius.circular(4.506), clockwise: false)
      ..close();

    final topLeft = Path()
      ..moveTo(9.866, 16.619)
      ..arcToPoint(const Offset(7.613, 20.521),
          radius: const Radius.circular(4.506), clockwise: false)
      ..lineTo(7.613, 33.698)
      ..arcToPoint(const Offset(8.387, 35.039),
          radius: const Radius.circular(1.549), clockwise: false)
      ..lineTo(14.886, 38.792)
      ..arcToPoint(const Offset(16.435, 38.792),
          radius: const Radius.circular(1.549), clockwise: false)
      ..lineTo(22.723, 35.161)
      ..arcToPoint(const Offset(23.708, 33.454),
          radius: const Radius.circular(1.971), clockwise: false)
      ..lineTo(23.708, 28.351)
      ..arcToPoint(const Offset(24.694, 26.644),
          radius: const Radius.circular(1.971), clockwise: true)
      ..lineTo(29.114, 24.092)
      ..arcToPoint(const Offset(30.099, 22.385),
          radius: const Radius.circular(1.971), clockwise: false)
      ..lineTo(30.099, 12.93)
      ..arcToPoint(const Offset(30.874, 11.588),
          radius: const Radius.circular(1.549), clockwise: true)
      ..lineTo(36.669, 8.243)
      ..arcToPoint(const Offset(36.669, 6.535),
          radius: const Radius.circular(0.986), clockwise: false)
      ..lineTo(34.253, 5.141)
      ..arcToPoint(const Offset(29.747, 5.141),
          radius: const Radius.circular(4.506), clockwise: false)
      ..close();

    canvas.drawPath(bottom, Paint()..color = bottomColor);
    canvas.drawPath(right, Paint()..color = rightColor);
    canvas.drawPath(topLeft, Paint()..color = topLeftColor);
  }

  void _paintStandard(
    Canvas canvas,
    Color bottomColor,
    Color rightColor,
    Color topLeftColor,
  ) {
    final bottom = Path()
      ..moveTo(240.947, 462.349)
      ..arcToPoint(const Offset(271.053, 462.349),
          radius: const Radius.circular(30.106), clockwise: false)
      ..lineTo(362.784, 409.388)
      ..arcToPoint(const Offset(369.773, 397.283),
          radius: const Radius.circular(13.978), clockwise: false)
      ..lineTo(369.773, 340.31)
      ..arcToPoint(const Offset(362.784, 328.205),
          radius: const Radius.circular(13.978), clockwise: false)
      ..lineTo(315.056, 300.649)
      ..arcToPoint(const Offset(297.853, 300.649),
          radius: const Radius.circular(17.203), clockwise: false)
      ..lineTo(264.602, 319.847)
      ..arcToPoint(const Offset(247.398, 319.847),
          radius: const Radius.circular(17.203), clockwise: true)
      ..lineTo(214.147, 300.649)
      ..arcToPoint(const Offset(196.944, 300.649),
          radius: const Radius.circular(17.203), clockwise: false)
      ..lineTo(140.077, 333.481)
      ..arcToPoint(const Offset(126.099, 333.481),
          radius: const Radius.circular(13.978), clockwise: true)
      ..lineTo(84.285, 309.34)
      ..arcToPoint(const Offset(69.77, 317.72),
          radius: const Radius.circular(9.677), clockwise: false)
      ..lineTo(69.77, 346.139)
      ..arcToPoint(const Offset(84.823, 372.211),
          radius: const Radius.circular(30.106), clockwise: false)
      ..close();

    final right = Path()
      ..moveTo(442.23, 165.861)
      ..arcToPoint(const Offset(427.177, 139.789),
          radius: const Radius.circular(30.106), clockwise: false)
      ..lineTo(335.446, 86.828)
      ..arcToPoint(const Offset(321.469, 86.828),
          radius: const Radius.circular(13.978), clockwise: false)
      ..lineTo(272.128, 115.315)
      ..arcToPoint(const Offset(265.139, 127.42),
          radius: const Radius.circular(13.978), clockwise: false)
      ..lineTo(265.139, 182.531)
      ..arcToPoint(const Offset(273.741, 197.43),
          radius: const Radius.circular(17.203), clockwise: false)
      ..lineTo(306.992, 216.627)
      ..arcToPoint(const Offset(315.594, 231.526),
          radius: const Radius.circular(17.203), clockwise: true)
      ..lineTo(315.594, 269.921)
      ..arcToPoint(const Offset(324.195, 284.819),
          radius: const Radius.circular(17.203), clockwise: false)
      ..lineTo(381.062, 317.652)
      ..arcToPoint(const Offset(388.051, 329.757),
          radius: const Radius.circular(13.978), clockwise: true)
      ..lineTo(388.051, 378.04)
      ..arcToPoint(const Offset(402.566, 386.42),
          radius: const Radius.circular(9.677), clockwise: false)
      ..lineTo(427.177, 372.211)
      ..arcToPoint(const Offset(442.23, 346.139),
          radius: const Radius.circular(30.106), clockwise: false)
      ..close();

    final topLeft = Path()
      ..moveTo(84.823, 139.789)
      ..arcToPoint(const Offset(69.77, 165.861),
          radius: const Radius.circular(30.106), clockwise: false)
      ..lineTo(69.77, 271.783)
      ..arcToPoint(const Offset(76.759, 283.888),
          radius: const Radius.circular(13.978), clockwise: false)
      ..lineTo(126.099, 312.375)
      ..arcToPoint(const Offset(140.077, 312.375),
          radius: const Radius.circular(13.978), clockwise: false)
      ..lineTo(187.805, 284.819)
      ..arcToPoint(const Offset(196.406, 269.921),
          radius: const Radius.circular(17.203), clockwise: false)
      ..lineTo(196.406, 231.526)
      ..arcToPoint(const Offset(205.008, 216.627),
          radius: const Radius.circular(17.203), clockwise: true)
      ..lineTo(238.259, 197.43)
      ..arcToPoint(const Offset(246.861, 182.531),
          radius: const Radius.circular(17.203), clockwise: false)
      ..lineTo(246.861, 116.867)
      ..arcToPoint(const Offset(253.85, 104.762),
          radius: const Radius.circular(13.978), clockwise: true)
      ..lineTo(295.664, 80.621)
      ..arcToPoint(const Offset(295.664, 63.86),
          radius: const Radius.circular(9.677), clockwise: false)
      ..lineTo(271.053, 49.651)
      ..arcToPoint(const Offset(240.947, 49.651),
          radius: const Radius.circular(30.106), clockwise: false)
      ..close();

    canvas.drawPath(bottom, Paint()..color = bottomColor);
    canvas.drawPath(right, Paint()..color = rightColor);
    canvas.drawPath(topLeft, Paint()..color = topLeftColor);
  }

  @override
  bool shouldRepaint(covariant _SynapLogoPainter old) =>
      old.dark != dark || old.useMicro != useMicro;
}
