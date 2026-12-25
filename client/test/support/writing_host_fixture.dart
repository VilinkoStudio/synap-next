import 'package:synap_client/backend/record_actions.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/writing_host.dart';
import 'package:synap_client/writing/writing_store.dart';

/// 测试宿主演工作稿协议：草稿只放在内存里，正式保存时才走原有的写入入口。
///
/// 自动保存只更新草稿，不构造实体；收尾按 `write.kind` 走 [createInScene]
/// 或 `std/HasText@1.set_body`。写失败时草稿留着，重试可以再写；写成以后
/// 同一份收尾重放只返回原来的回执。
mixin WritingHostFixture implements WritingHost {
  final drafts = <String, Map<String, dynamic>>{};
  final settled = <String, WritingReceipt?>{};

  SynapBackend get _writingBackend => this as SynapBackend;

  @override
  Future<Map<String, dynamic>> writing(Map<String, dynamic> command) async {
    final op = command['op'] as String;
    final id = command['id'] as String?;
    switch (op) {
      case 'list':
        return {
          'writings': [
            for (final MapEntry(:key, :value)
                in drafts.entries.toList().reversed)
              {'id': key, 'updated_ms': 0, ...value},
          ],
        };
      case 'put':
        return _put(id!, command);
      case 'discard':
        return _discard(id!, command);
      case 'publish':
        return _publish(id!, command);
    }
    throw UnsupportedError('unknown writing command $op');
  }

  Map<String, dynamic> _put(String id, Map<String, dynamic> command) {
    if (settled.containsKey(id)) {
      throw WritingRefused(WritingReason.settled, receipt: settled[id]);
    }
    final expected = command['expected'] as int;
    final body = command['body'] as String;
    final current = drafts[id];
    final revision = current?['revision'] as int? ?? 0;
    // 没收到回复的自动保存会重发同一页；认出来就不多推一版。
    if (current != null &&
        current['body'] == body &&
        (revision == expected || revision == expected + 1)) {
      return {'revision': revision};
    }
    if (revision != expected) {
      throw const WritingRefused(WritingReason.moved);
    }
    final saved = expected + 1;
    drafts[id] = {
      'revision': saved,
      'body': body,
      'target': command['target'],
    };
    return {'revision': saved};
  }

  Map<String, dynamic> _discard(String id, Map<String, dynamic> command) {
    final expected = command['expected'] as int;
    final draft = drafts[id];
    if (draft != null) {
      if (draft['revision'] != expected) {
        throw const WritingRefused(WritingReason.moved);
      }
      drafts.remove(id);
    }
    settled.putIfAbsent(id, () => null);
    return {};
  }

  Future<Map<String, dynamic>> _publish(
    String id,
    Map<String, dynamic> command,
  ) async {
    if (settled.containsKey(id)) {
      final receipt = settled[id];
      if (receipt == null) throw const WritingRefused(WritingReason.settled);
      return {'entity': receipt.entity, 'head': receipt.head};
    }
    final draft = drafts[id];
    if (draft == null) throw const WritingRefused(WritingReason.settled);
    if (draft['revision'] != command['revision']) {
      throw const WritingRefused(WritingReason.moved);
    }
    final write = (command['write'] as Map).cast<String, dynamic>();
    final receipt = switch (write['kind']) {
      'create' => await _create(write),
      'edit' => await _edit(write, draft['body'] as String),
      final kind => throw StateError('unknown writing kind $kind'),
    };
    drafts.remove(id);
    settled[id] = receipt;
    return {'entity': receipt.entity, 'head': receipt.head};
  }

  Future<WritingReceipt> _create(Map<String, dynamic> write) async {
    final entity = await createInScene(
      _writingBackend,
      write['schema'] as String,
      (write['args'] as Map).cast<String, dynamic>(),
      write['context'] as String?,
    );
    return WritingReceipt(entity, '');
  }

  Future<WritingReceipt> _edit(Map<String, dynamic> write, String body) async {
    final backend = _writingBackend;
    final entity = write['entity'] as String;
    final current = await backend.getEntity(entity);
    if (current['deleted'] == true) {
      throw const WritingRefused(WritingReason.deleted);
    }
    final head = headOf(current);
    if (head != write['base']) {
      throw WritingRefused(WritingReason.changed, head: head);
    }
    if (bodyOf(current) != body) {
      await backend.callEntity(entity, 'std/HasText@1', 'set_body', {
        'body': body,
      });
    }
    return WritingReceipt(entity, head);
  }
}
