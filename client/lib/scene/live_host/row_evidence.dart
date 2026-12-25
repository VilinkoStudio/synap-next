part of '../live_host_views.dart';

const _membersProjection = 'synap.workspace/members';
const _checkable = 'std/Checkable@1';
const _attachedTo = 'std/AttachedTo@1';

/// 宿主对一份数据的唯一解释：它指向谁、凭什么匹配视图、表达式能读到什么。
///
/// 只认类型化引用和成功抽取的 Trait。行键、标题、同名字段和形似 UUID 的文本
/// 都不是证据；没有证据的数据仍可读，只是不能导航或写入。
class _Evidence {
  const _Evidence._({
    this.projection,
    this.fields,
    this.scalar,
    this.id,
    this.schema,
    this.traits = const {},
    this.capabilities = const [],
    this.isStream = false,
    this.preview,
    this.sourceLabel,
  });

  /// 一条投影覆盖行。
  factory _Evidence.row(String? projection, Object? value) {
    if (value is! Map) {
      return _Evidence._(projection: projection, scalar: value);
    }
    final fields = value.cast<String, dynamic>();
    final id = refIdOf(fields['id']);
    final traits = _coveredTraits(projection, fields);
    return _Evidence._(
      projection: projection,
      fields: fields,
      id: id,
      schema: _schemaOf(fields),
      traits: traits,
      capabilities: _declaredTraits(fields) ?? traits.keys.toList(),
      // 流式行按形状识别，不看投影名或 Schema 名。
      isStream:
          id != null &&
          refIdOf(fields['context']) != null &&
          fields['at_ms'] is int &&
          fields['traits'] is Map,
    );
  }

  /// 一次完整读取的实体。它不来自投影，也就没有 `row.*`。
  factory _Evidence.entity(String id, Map entity) {
    final traits = _traitValues(entity['traits']);
    return _Evidence._(
      fields: const {},
      id: id,
      schema: _schemaOf(entity),
      traits: traits,
      capabilities: traits.keys.toList(),
    );
  }

  final String? projection;

  /// 覆盖值里的字段。标量行没有字段，只有 [scalar]。
  final Map<String, dynamic>? fields;
  final Object? scalar;

  /// 类型化目标，导航和写入只能指向它。
  final String? id;
  final String? schema;

  /// 表达式能读到的 Trait 值。
  final Map<String, dynamic> traits;

  /// 匹配视图和发起操作所凭的 Trait 名称。行可以只报名称而不带值。
  final List<String> capabilities;

  /// 流式行自带类型、能力和情景，不必再取实体或预览。
  final bool isStream;

  /// 目标自己的预览，以及来源的名字。见 [withPreviews]。
  final Map<String, dynamic>? preview;
  final String? sourceLabel;

  /// 能读的正文。完整的正文按 Markdown 排；只有摘录、或者只是名字像正文的
  /// 普通字段，就照字面显示，也绝不当成全文。
  ///
  /// 新增一个只读的正文入口，只要在这里说清它凭什么。
  _Passage? get passage {
    final body = traits['std/HasText@1']?['body'];
    if (body is String && body.trim().isNotEmpty) return _Passage.body(body);
    for (final value in [
      fields?['excerpt'],
      preview?['excerpt'],
      for (final key in const ['body', 'text', 'summary']) fields?[key],
    ]) {
      if (value is String && value.trim().isNotEmpty) {
        return _Passage.plain(value.trim());
      }
    }
    return null;
  }

  /// 类型化来源（挂在谁上）和情景（在谁里面）。
  String? get subject => refIdOf(fields?['subject']);
  String? get context => refIdOf(fields?['context']);

  /// 这一行还缺谁的预览。[own] 为真时缺自己的；否则只有没标题的待办缺来源的。
  String? missingPreview({required bool own}) {
    if (isStream || fields == null) return null;
    if (own) return id;
    return projection == workspaceTodos && _firstLine(fields!['title']) == null
        ? subject
        : null;
  }

  /// 补上订阅到的预览。待办只借来源的名字，不借任何身份或能力：
  /// 它自己也可能是别的行的来源，因而同样出现在 [previews] 里。
  _Evidence withPreviews(_PreviewRows previews) {
    final isTodo = projection == workspaceTodos;
    final own = isTodo || isStream ? null : previews[id];
    final source = isTodo ? previews[subject] : null;
    if (own == null && source == null) return this;
    final traits = own == null ? this.traits : _coveredTraits(projection, own);
    return _Evidence._(
      projection: projection,
      fields: fields,
      id: id,
      schema: _schemaOf(own) ?? schema,
      traits: traits,
      capabilities: _declaredTraits(fields!) ?? traits.keys.toList(),
      preview: own,
      sourceLabel: _labelOf(source),
    );
  }
}

/// 一段可读的文字，和它能不能当 Markdown 正文读。
class _Passage {
  const _Passage.body(this.text) : isBody = true;
  const _Passage.plain(this.text) : isBody = false;
  final String text;
  final bool isBody;

  /// 只放得下一行时用的名字。
  String? get label =>
      _firstLine(isBody ? markdownFirstLine(text) ?? text : text);
}

String? _schemaOf(Map? value) =>
    value?['schema'] is String ? value!['schema'] as String : null;

List<String>? _declaredTraits(Map row) => row['traits'] is List
    ? (row['traits'] as List).whereType<String>().toList()
    : null;

Map<String, dynamic> _traitValues(Object? raw) => raw is Map
    ? {
        for (final entry in raw.entries)
          if (entry.key is String &&
              entry.value is Map &&
              !(entry.value as Map).containsKey('error'))
            entry.key as String: entry.value,
      }
    : const {};

/// These named projections explicitly map successful extracts to flat fields.
/// A similarly named field in an arbitrary row (including timeline) is not proof.
Map<String, dynamic> _coveredTraits(String? projection, Map row) {
  if (row['traits'] != null) return _traitValues(row['traits']);
  if (projection != _attachmentsProjection && projection != workspaceTodos) {
    return const {};
  }
  final title = row['title'];
  return {
    if (title is String &&
        (projection == _attachmentsProjection || title.isNotEmpty))
      'std/Titled@1': {'title': title},
    if (row['done'] is bool) _checkable: {'done': row['done']},
    if (refIdOf(row['subject']) != null)
      _attachedTo: {'subject': row['subject']},
    if (row['tags'] is List) 'std/Tagged@1': {'tags': row['tags']},
  };
}

String? _labelOf(Map<String, dynamic>? preview) {
  if (preview == null) return null;
  final traits = _traitValues(preview['traits']);
  return _firstLine(traits['std/Titled@1']?['title']) ??
      _Evidence._(traits: traits, preview: preview).passage?.label;
}

String? _firstLine(Object? value) {
  if (value is! String) return null;
  final text = value.trimLeft();
  if (text.isEmpty) return null;
  final preview = text.length <= 160
      ? text
      : String.fromCharCodes(text.runes.take(160));
  return LineSplitter.split(preview).first.trimRight();
}
