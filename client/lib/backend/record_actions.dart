import 'synap_backend.dart';

/// Choose the writer from the target vault, never by retrying a failed write.
enum QuickRecord {
  record('std/record@1'),
  note('synap.workspace/note@1');

  const QuickRecord(this.schema);
  final String schema;

  static QuickRecord? fromCatalog(Map<String, dynamic>? catalog) {
    final schemas = catalog?['schemas'];
    if (schemas is! List) return null;
    for (final format in values) {
      if (schemas.any((s) => s is Map && s['id'] == format.schema)) {
        return format;
      }
    }
    return null;
  }

  /// 一段正文写成这种记录时的构造参数。
  Map<String, dynamic> args(
    String text, {
    Map<String, dynamic> attributes = const {},
  }) => switch (this) {
    record => {
      'body': text,
      if (attributes.isNotEmpty) 'attributes': attributes,
    },
    note when attributes.isEmpty => {
      'title': text.trim().split('\n').first,
      'text': text,
    },
    note => throw StateError('当前库不支持给记录加关联'),
  };
}

Future<String> createInScene(
  SynapBackend backend,
  String schema,
  Map<String, dynamic> args,
  String? contextId,
) {
  if (contextId == null) return backend.createEntity(schema, args);
  if (backend is! DraftWrites) throw StateError('当前连接无法写入情景');
  return backend.captureInContext(schema, args, contextId);
}

/// Entries come from the target catalog. Requirements apply to the source
/// instance, not the union of traits its schema could implement.
List<RecordEntry> recordEntries(
  Map<String, dynamic>? catalog,
  Map<String, dynamic> traits,
) {
  final schemas = catalog?['schemas'];
  if (schemas is! List) return const [];
  final result = <RecordEntry>[];
  for (final row in schemas) {
    if (row case {
      'id': String schema,
      'entry':
          {'label': String label, 'subject': String subject} && final entry,
    }) {
      final requires = entry['requires'];
      if (requires != null && traits[requires] == null) continue;
      result.add(
        RecordEntry._(
          schema,
          label,
          subject,
          entry['prefill'] as String?,
          entry['provides'] as String?,
        ),
      );
    }
  }
  return result;
}

class RecordEntry {
  const RecordEntry._(
    this.schema,
    this.label,
    this.subject,
    this.prefill,
    this.provides,
  );
  final String schema, label, subject;
  final String? prefill, provides;

  /// The small catalog intentionally omits constructor signatures.
  Future<Map<String, dynamic>> parameters(SynapBackend backend) async {
    final info = await backend.schemaInfo(schema);
    if (info['construct'] case {'args': Map args}) {
      if (args.containsKey(subject)) {
        return Map<String, dynamic>.from(args)..remove(subject);
      }
    }
    throw StateError('构造入口已变化，请刷新后重试');
  }

  Future<String> create(
    SynapBackend backend,
    String sourceId,
    Map<String, dynamic> values,
  ) {
    if (values.containsKey(subject)) throw ArgumentError('不能替换来源');
    final trait = provides;
    if ((trait, backend) case (String traitId, AttachmentWriter writer)) {
      return writer.attachEntity(sourceId, traitId, schema, values);
    }
    // A bound FFI session (including previews) uses its existing constructor.
    return backend.createEntity(schema, {
      ...values,
      subject: {r'$ref': sourceId},
    });
  }
}
