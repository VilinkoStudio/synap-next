import '../backend/record_actions.dart';
import '../backend/synap_backend.dart';
import '../backend/writing_host.dart';

/// 草稿存在哪里、谁读得到。界面照这里说，不各写一套。
enum WritingHome {
  device('草稿只存在这台设备的资料库里，已加密，不会同步出去'),
  node('草稿存在所连接的节点上，能访问这个节点的人都读得到'),
  memory('这个节点还不能存草稿，关掉应用就没有了');

  const WritingHome(this.where);
  final String where;
}

/// 还没收尾、已经落盘的一份。
class StoredWriting {
  const StoredWriting({
    required this.id,
    required this.revision,
    required this.updated,
    required this.body,
    required this.target,
  });

  final String id, body;
  final int revision;
  final DateTime updated;
  final Map<String, dynamic> target;
}

/// 正式保存写成什么：新建一条，或者换掉已有记录的正文。
sealed class WritingWrite {
  const WritingWrite();
  Map<String, dynamic> toJson();
}

final class CreateRecord extends WritingWrite {
  const CreateRecord(this.schema, this.args, this.context);
  final String schema;
  final Map<String, dynamic> args;
  final String? context;

  @override
  Map<String, dynamic> toJson() => {
    'kind': 'create',
    'schema': schema,
    'args': args,
    'context': ?context,
  };
}

final class ReplaceBody extends WritingWrite {
  const ReplaceBody(this.entity, this.base, {this.before, required this.body});
  final String entity, base, body;

  /// 开始改时的正文。宿主自己按 [base] 核对，只有替补的写法才用得上。
  final String? before;

  @override
  Map<String, dynamic> toJson() => {
    'kind': 'edit',
    'entity': entity,
    'base': base,
  };
}

/// 工作稿的存取。只管一份草稿怎么落盘、怎么变成正式的一版。
abstract interface class WritingStore {
  WritingHome get home;
  Future<List<StoredWriting>> list();

  /// 返回存好的版本。[expected] 是上次存好的版本，第一次是 0。
  Future<int> put(
    String id,
    int expected,
    String body,
    Map<String, dynamic> target,
  );
  Future<void> discard(String id);
  Future<WritingReceipt> publish(String id, int revision, WritingWrite write);
}

/// 有工作稿能力的宿主。
class HostedWritings implements WritingStore {
  const HostedWritings(this._host, this._owner, this.home);
  final WritingHost _host;
  final String _owner;

  @override
  final WritingHome home;

  Future<Map<String, dynamic>> _run(String op, Map<String, dynamic> rest) =>
      _host.writing({'op': op, 'owner': _owner, ...rest});

  @override
  Future<List<StoredWriting>> list() async => [
    for (final item in (await _run('list', {}))['writings'] as List)
      StoredWriting(
        id: item['id'] as String,
        revision: item['revision'] as int,
        updated: DateTime.fromMillisecondsSinceEpoch(item['updated_ms'] as int),
        body: item['body'] as String,
        target: (item['target'] as Map? ?? const {}).cast<String, dynamic>(),
      ),
  ];

  @override
  Future<int> put(
    String id,
    int expected,
    String body,
    Map<String, dynamic> target,
  ) async =>
      (await _run('put', {
            'id': id,
            'expected': expected,
            'body': body,
            'target': target,
          }))['revision']
          as int;

  @override
  Future<void> discard(String id) => _run('discard', {'id': id});

  @override
  Future<WritingReceipt> publish(
    String id,
    int revision,
    WritingWrite write,
  ) async {
    final receipt = await _run('publish', {
      'id': id,
      'revision': revision,
      'write': write.toJson(),
    });
    return WritingReceipt(
      receipt['entity'] as String,
      receipt['head'] as String,
    );
  }
}

/// 旧节点没有工作稿能力：草稿只留在内存里，保存走原来的写入口。
/// 没收到回复的重试分不清写没写成，这一点和从前一样。
class SessionWritings implements WritingStore {
  const SessionWritings(this._backend);
  final SynapBackend _backend;

  @override
  WritingHome get home => WritingHome.memory;
  @override
  Future<List<StoredWriting>> list() async => const [];
  @override
  Future<int> put(String id, int expected, String body, Map target) async =>
      expected + 1;
  @override
  Future<void> discard(String id) async {}

  @override
  Future<WritingReceipt> publish(
    String id,
    int revision,
    WritingWrite write,
  ) async {
    switch (write) {
      case CreateRecord(:final schema, :final args, :final context):
        final entity = await createInScene(_backend, schema, args, context);
        return WritingReceipt(entity, '');
      case ReplaceBody(:final entity, :final before, :final body):
        final current = await _backend.getEntity(entity);
        if (current['deleted'] == true) {
          throw const WritingRefused(WritingReason.deleted);
        }
        final now = bodyOf(current);
        if (before != null && now != before) {
          throw WritingRefused(WritingReason.changed, head: headOf(current));
        }
        if (now != body) {
          await _backend.callEntity(entity, 'std/HasText@1', 'set_body', {
            'body': body,
          });
        }
        return WritingReceipt(entity, '');
    }
  }
}

/// 完整读取的实体里的正文。摘要不是正文，这里不认。
String? bodyOf(Map entity) {
  final traits = entity['traits'];
  final text = traits is Map ? traits['std/HasText@1'] : null;
  final body = text is Map ? text['body'] : null;
  return body is String ? body : null;
}

/// 完整读取的实体现在的头块，历史按新到旧排。
String headOf(Map entity) => switch (entity['history']) {
  [{'block': final String block}, ...] => block,
  _ => '',
};
