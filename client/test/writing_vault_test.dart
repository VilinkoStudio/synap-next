import 'dart:io';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/ffi_backend.dart';
import 'package:synap_client/backend/writing_host.dart';
import 'package:synap_client/writing/writing.dart';
import 'package:synap_client/writing/writing_store.dart';

/// 写作在真实资料库上走一遍：临时目录，真实加密卷，真实 FFI。
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() async {
    FlutterSecureStorage.setMockInitialValues({});
    await initBundledBackend();
  });

  Future<Directory> vault() async {
    final directory = await Directory.systemTemp.createTemp('synap-writing-');
    addTearDown(() => directory.delete(recursive: true));
    return directory;
  }

  Future<(FfiBackend, WritingShelf)> open(Directory directory) async {
    final backend = FfiBackend(dataDir: directory.path);
    addTearDown(backend.close);
    final shelf = WritingShelf();
    await shelf.connect(backend);
    return (backend, shelf);
  }

  test('写到一半退出，重开接着写；正式记录里只有最后一版', () async {
    final directory = await vault();
    var (backend, shelf) = await open(directory);
    expect(shelf.home, WritingHome.device);
    final before = (await backend.search('海边', limit: 10)).length;

    final first = shelf.at(Object(), 'today');
    for (final text in ['今天', '今天去了', '今天去了海边']) {
      first.text.text = text;
      await shelf.flush();
    }
    expect(first.state, WritingState.kept);
    // 自动保存不进正文，也不进搜索。
    expect(await backend.search('海边', limit: 10), hasLength(before));
    await shelf.disconnect();
    await backend.close();

    (backend, shelf) = await open(directory);
    final again = shelf.at(Object(), 'today');
    expect(again.text.text, '今天去了海边');
    again.text.text = '# 海边\n\n今天去了海边，**风很大**。\n';
    final receipt = (await again.submit())!;
    final entity = await backend.getEntity(receipt.entity);
    expect(bodyOf(entity), '# 海边\n\n今天去了海边，**风很大**。\n');
    expect(entity['history'], hasLength(1));
    expect(receipt.head, headOf(entity));

    // 收尾以后没有草稿能复活。
    await shelf.disconnect();
    await backend.close();
    (backend, shelf) = await open(directory);
    expect(shelf.unfinished, isEmpty);
    expect(bodyOf(await backend.getEntity(receipt.entity)), contains('风很大'));
  });

  test('改正文时别处先改了：不覆盖，字还在，确认后才换掉', () async {
    final (backend, shelf) = await open(await vault());
    final written = await (shelf.at(
      Object(),
      'today',
    )..text.text = '原来的').submit();
    final entity = await backend.getEntity(written!.entity);

    final edit = shelf.edit(written.entity, headOf(entity), bodyOf(entity)!);
    edit.text.text = '我改的';
    await shelf.flush();
    expect(bodyOf(await backend.getEntity(written.entity)), '原来的');

    await backend.callEntity(written.entity, 'std/HasText@1', 'set_body', {
      'body': '别处改的',
    });
    expect(await edit.submit(), isNull);
    expect(edit.refusal!.reason, WritingReason.changed);
    expect(edit.text.text, '我改的');
    expect(bodyOf(await backend.getEntity(written.entity)), '别处改的');

    final reviewed = (await edit.currentBody())!;
    expect(reviewed.body, '别处改的');
    expect(await edit.overwrite(reviewed.head), isNotNull);
    expect(bodyOf(await backend.getEntity(written.entity)), '我改的');
  });

  test('放弃的草稿重开也不回来', () async {
    final directory = await vault();
    var (backend, shelf) = await open(directory);
    final writing = shelf.at(Object(), 'today')..text.text = '不想要的';
    await shelf.flush();
    await writing.discard();
    await shelf.disconnect();
    await backend.close();
    (backend, shelf) = await open(directory);
    expect(shelf.unfinished, isEmpty);
  });
}
