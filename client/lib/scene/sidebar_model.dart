import '../backend/workspace_pages.dart';

/// 侧栏里的一个可打开条目：页面或情景。
sealed class SidebarItem {
  const SidebarItem();

  String get id;
  String get title;
  List<String> get tags;
}

final class SidebarPageItem extends SidebarItem {
  const SidebarPageItem(this.page);

  final WorkspacePage page;

  @override
  String get id => page.id;
  @override
  String get title => page.title;
  @override
  List<String> get tags => page.tags;
}

final class SidebarContextItem extends SidebarItem {
  const SidebarContextItem(this.context);

  final WorkspaceContext context;

  @override
  String get id => context.id;
  @override
  String get title => context.title;
  @override
  List<String> get tags => context.tags;
  int get memberCount => context.memberCount;
}

/// 侧栏分组：同一个首标签的页面与情景放在一起。
class SidebarGroup {
  const SidebarGroup({
    required this.key,
    required this.label,
    required this.items,
  });

  final String key;
  final String label;
  final List<SidebarItem> items;
}

/// 把数据库里的页面与情景折叠成侧栏分组。
///
/// 规则：
/// - 分组键取 `tags.firstOrNull`；
/// - 「日常」组永远排第一（同类内页面按 position 升序、情景按标题）；
/// - 其他标签组按标签名稳定排序；
/// - 无标签情景进「情景」组，无标签页面进「页面」组（空组省略）。
List<SidebarGroup> buildSidebarGroups({
  required List<WorkspacePage> pages,
  required List<WorkspaceContext> contexts,
}) {
  final byTag = <String, List<SidebarItem>>{};

  void put(String key, SidebarItem item) =>
      byTag.putIfAbsent(key, () => []).add(item);

  for (final page in pages) {
    put(page.tags.isNotEmpty ? page.tags.first : '页面', SidebarPageItem(page));
  }
  for (final context in contexts) {
    put(
      context.tags.isNotEmpty ? context.tags.first : '情景',
      SidebarContextItem(context),
    );
  }

  for (final items in byTag.values) {
    items.sort((a, b) {
      final aPage = a is SidebarPageItem ? a : null;
      final bPage = b is SidebarPageItem ? b : null;
      if (aPage != null && bPage != null) {
        final byPosition = aPage.page.position.compareTo(bPage.page.position);
        return byPosition != 0 ? byPosition : aPage.id.compareTo(bPage.id);
      }
      // 页面恒在情景之前，同组里两类都出现时也保持稳定。
      if (aPage != null) return -1;
      if (bPage != null) return 1;
      final byTitle = a.title.compareTo(b.title);
      return byTitle != 0 ? byTitle : a.id.compareTo(b.id);
    });
  }

  final groups = <SidebarGroup>[];
  void add(String key, {bool keepEmpty = false}) {
    final items = byTag.remove(key);
    if ((items == null || items.isEmpty) && !keepEmpty) return;
    groups.add(SidebarGroup(key: key, label: key, items: items ?? const []));
  }

  add('日常');

  final tags = byTag.keys.where((key) => key != '情景' && key != '页面').toList()
    ..sort();
  for (final key in tags) {
    add(key);
  }
  // 情景组常驻：即使还没有情景，也保留「+」入口。
  add('情景', keepEmpty: true);
  add('页面');
  return groups;
}

/// 行是否落在 [now] 的本地自然日内：`at_ms` 必须是整数毫秒。
bool isRowToday(Map row, {DateTime? now}) {
  final ms = row['at_ms'];
  if (ms is! int) return false;
  final today = now ?? DateTime.now();
  final start = DateTime(today.year, today.month, today.day);
  final end = DateTime(today.year, today.month, today.day + 1);
  final at = DateTime.fromMillisecondsSinceEpoch(ms);
  return !at.isBefore(start) && at.isBefore(end);
}
