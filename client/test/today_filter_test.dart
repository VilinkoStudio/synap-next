import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/workspace_pages.dart';

void main() {
  for (final day in [
    DateTime(2026, 12, 12),
    DateTime(2026, 12, 31),
    DateTime(2026, 3, 8),
  ]) {
    test('今日按当地自然日订阅时间线，包括零点，不包括次日零点：$day', () {
      final end = DateTime(day.year, day.month, day.day + 1);
      final range = timelineToday(DateTime(day.year, day.month, day.day, 13));
      bool contains(int ms) => range.start <= -ms && -ms < range.end;
      expect(contains(day.millisecondsSinceEpoch - 1), isFalse);
      expect(contains(day.millisecondsSinceEpoch), isTrue);
      expect(contains(end.millisecondsSinceEpoch - 1), isTrue);
      expect(contains(end.millisecondsSinceEpoch), isFalse);
      expect(range.expires, end);
    });
  }
}
