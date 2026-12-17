import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/scene/sidebar_model.dart';

void main() {
  final now = DateTime(2026, 12, 12, 12, 0);

  int ms(DateTime at) => at.millisecondsSinceEpoch;

  test('今天的起点与终点：00:00 算今天，次日 00:00 不算', () {
    final start = DateTime(2026, 12, 12);
    final end = DateTime(2026, 12, 13);

    expect(isRowToday({'at_ms': ms(start)}, now: now), isTrue);
    expect(
      isRowToday({
        'at_ms': ms(end.subtract(const Duration(milliseconds: 1))),
      }, now: now),
      isTrue,
    );
    expect(
      isRowToday({
        'at_ms': ms(start.subtract(const Duration(milliseconds: 1))),
      }, now: now),
      isFalse,
    );
    expect(isRowToday({'at_ms': ms(end)}, now: now), isFalse);
  });

  test('昨天与明天都不算今天', () {
    expect(
      isRowToday({'at_ms': ms(DateTime(2026, 12, 11, 23, 59))}, now: now),
      isFalse,
    );
    expect(
      isRowToday({'at_ms': ms(DateTime(2026, 12, 12, 23, 59))}, now: now),
      isTrue,
    );
    expect(
      isRowToday({'at_ms': ms(DateTime(2026, 12, 13, 0, 1))}, now: now),
      isFalse,
    );
  });

  test('缺失或非整数 at_ms 一律不算今天', () {
    expect(isRowToday(const {}, now: now), isFalse);
    expect(isRowToday({'at_ms': '2026-12-12'}, now: now), isFalse);
    expect(isRowToday({'at_ms': 1.5}, now: now), isFalse);
  });

  test('跨月边界按本地自然日判断', () {
    final midnight = DateTime(2026, 13, 1);
    expect(
      isRowToday({
        'at_ms': ms(DateTime(2026, 12, 31, 23, 59, 59)),
      }, now: midnight),
      isFalse,
    );
  });
}
