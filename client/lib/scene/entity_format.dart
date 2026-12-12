/// 实体值与投影行的纯格式化工具：不依赖 Flutter / BuildContext。
library;

bool isTypedRef(dynamic value) => value is Map && value[r'$ref'] is String;

String? refIdOf(dynamic value) =>
    isTypedRef(value) ? value[r'$ref'] as String : null;

bool isHlc(dynamic value) =>
    value is Map &&
    value[r'$hlc'] is List &&
    (value[r'$hlc'] as List).length == 3;

String formatTime(int ms) {
  final at = DateTime.fromMillisecondsSinceEpoch(ms, isUtc: true).toLocal();
  final date =
      '${at.year}-${at.month.toString().padLeft(2, '0')}-${at.day.toString().padLeft(2, '0')} '
      '${at.hour.toString().padLeft(2, '0')}:${at.minute.toString().padLeft(2, '0')}';
  final ago = DateTime.now().difference(at);
  final rel = ago.isNegative
      ? '未来'
      : ago.inMinutes < 1
      ? '刚刚'
      : ago.inHours < 1
      ? '${ago.inMinutes} 分钟前'
      : ago.inDays < 1
      ? '${ago.inHours} 小时前'
      : ago.inDays < 30
      ? '${ago.inDays} 天前'
      : date;
  return '$date（$rel）';
}

String shortId(String id) => id.length <= 8 ? id : id.substring(0, 8);

String prettify(String name) => name.replaceAll('_', ' ');

/// 标准词汇表的字段标签，以 (Trait ID, 字段) 为键；未知组合显示原名。
String fieldLabel(String traitId, String field) {
  const labels = <String, String>{
    'std/Titled@1.title': '标题',
    'std/HasText@1.body': '正文',
    'std/Checkable@1.done': '完成',
    'std/Tagged@1.tags': '标签',
    'std/Temporal@1.at': '时间',
    'std/Temporal@1.due': '截止',
    'std/Context@1.members': '成员',
    'std/Tree@1.children': '子项',
    'std/Attention@1.reason': '原因',
    'std/Attention@1.since': '自',
    'std/Attention@1.due': '截止',
  };
  return labels['$traitId.$field'] ?? prettify(field);
}
