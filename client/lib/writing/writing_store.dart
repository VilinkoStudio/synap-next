import '../backend/writing_host.dart';

/// 草稿存在哪里、谁读得到。界面照这里说，不各写一套。
enum WritingHome {
  device('草稿只存在这台设备的资料库里，已加密，不会同步出去'),
  node('草稿存在所连接的节点上，能访问这个节点的人都读得到'),
  unsupported('请升级节点后再保存。输入尚未落盘，退出前请复制留存。');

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
  const ReplaceBody(this.entity, this.base);
  final String entity, base;

  @override
  Map<String, dynamic> toJson() => {
    'kind': 'edit',
    'entity': entity,
    'base': base,
  };
}

/// 工作稿必须通过宿主核对版本、落盘和原子发布，不走普通实体写入。
class HostedWritings {
  const HostedWritings(this._host, this._owner, this.home);
  final WritingHost _host;
  final String _owner;

  final WritingHome home;

  Future<Map<String, dynamic>> _run(String op, Map<String, dynamic> rest) =>
      _host.writing({'op': op, 'owner': _owner, ...rest});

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

  Future<void> discard(String id, int expected) =>
      _run('discard', {'id': id, 'expected': expected});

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
