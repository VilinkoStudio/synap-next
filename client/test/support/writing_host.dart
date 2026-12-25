import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/writing_host.dart';

/// 有工作稿能力的假宿主：按 `synap-runtime` 的规则核对版本和收尾。
/// 真规则由 `crates/synap-engine/tests/writings.rs` 在真实临时库上证明。
class WritingVault extends Fake implements SynapBackend, WritingHost {
  WritingVault({this.lists = const {'std/record@1'}});
  final Set<String> lists;

  /// 换一条连接也还在的东西：草稿、回执、正式记录。
  Map<String, Map<String, dynamic>> drafts = {};
  Map<String, WritingReceipt?> settled = {};
  Map<String, String> bodies = {};
  final created = <Map<String, dynamic>>[];

  final commands = <Map<String, dynamic>>[];
  Iterable<Map<String, dynamic>> ops(String op) =>
      commands.where((command) => command['op'] == op);

  /// 停住某种命令，或让它做完以后丢掉回复。
  final held = <String, Completer<void>>{};
  final lost = <String>{};
  Object? failure;

  /// 换成一条新连接，磁盘上的内容不变。
  WritingVault reopen() => WritingVault(lists: lists)
    ..drafts = drafts
    ..settled = settled
    ..bodies = bodies
    ..created.addAll(created);

  @override
  Future<Map<String, dynamic>> catalog() async => {
    'schemas': [
      for (final id in lists) {'id': id},
    ],
  };

  @override
  Future<Map<String, dynamic>> status() async => {'root': 'root'};
  @override
  Future<Map<String, dynamic>> read(Map<String, dynamic> queries) async => {
    'type': 'snapshot',
    'results': {
      for (final name in queries.keys) name: {'rows': const []},
    },
  };
  @override
  Stream<WatchFrame> watch(Map<String, dynamic> queries) async* {
    yield await read(queries);
  }

  @override
  Future<Map<String, dynamic>> schemaInfo(String id) async => {'id': id};
  @override
  Future<Map<String, dynamic>> traitInfo(String id) async => {'id': id};
  @override
  Future<void> close() async {}

  String headOf(String entity) => 'head:${bodies[entity]}';

  @override
  Future<Map<String, dynamic>> getEntity(String id) async => {
    'id': id,
    'schema': 'std/record@1',
    'heads': 1,
    'traits': {
      'std/HasText@1': {'body': bodies[id]},
    },
    'history': [
      {'block': headOf(id)},
    ],
  };

  @override
  Future<Map<String, dynamic>> writing(Map<String, dynamic> command) async {
    commands.add(command);
    if (failure case final error?) throw error;
    final op = command['op'] as String;
    await held[op]?.future;
    final result = _run(op, command);
    if (lost.remove(op)) throw StateError('连接断开');
    return result;
  }

  Map<String, dynamic> _run(String op, Map<String, dynamic> command) {
    final id = '${command['id']}';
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
        if (settled.containsKey(id)) {
          throw WritingRefused(WritingReason.settled, receipt: settled[id]);
        }
        final expected = command['expected'] as int;
        final now = drafts[id];
        final revision = now?['revision'] as int? ?? 0;
        if (now != null &&
            now['body'] == command['body'] &&
            (revision == expected || revision == expected + 1)) {
          return {'revision': revision};
        }
        if (revision != expected) {
          throw const WritingRefused(WritingReason.moved);
        }
        drafts[id] = {
          'revision': expected + 1,
          'body': command['body'],
          'target': command['target'],
        };
        return {'revision': expected + 1};
      case 'discard':
        if (drafts[id] case final draft?
            when draft['revision'] != command['expected']) {
          throw const WritingRefused(WritingReason.moved);
        }
        drafts.remove(id);
        settled.putIfAbsent(id, () => null);
        return {};
      case 'publish':
        if (settled.containsKey(id)) {
          final receipt = settled[id];
          if (receipt == null) {
            throw const WritingRefused(WritingReason.settled);
          }
          return {'entity': receipt.entity, 'head': receipt.head};
        }
        final draft = drafts[id]!;
        expect(draft['revision'], command['revision'], reason: '发布的必须是刚存的那一版');
        final write = command['write'] as Map;
        final body = draft['body'] as String;
        final String entity;
        if (write['kind'] == 'create') {
          entity = 'record-${created.length + 1}';
          expect((write['args'] as Map).values, contains(body));
          created.add({...write.cast()});
        } else {
          entity = write['entity'] as String;
          if (!bodies.containsKey(entity)) {
            throw const WritingRefused(WritingReason.deleted);
          }
          if (headOf(entity) != write['base']) {
            throw WritingRefused(WritingReason.changed, head: headOf(entity));
          }
        }
        bodies[entity] = body;
        drafts.remove(id);
        settled[id] = WritingReceipt(entity, headOf(entity));
        return {'entity': entity, 'head': headOf(entity)};
    }
    throw StateError(op);
  }
}
