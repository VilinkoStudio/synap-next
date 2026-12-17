import 'dart:async';
import 'dart:io';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_bridge_io.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/ffi_backend.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/store/range_store.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('草稿预览、目录订阅和页面 ID 使用同一份库', () async {
    FlutterSecureStorage.setMockInitialValues({});
    await initBundledBackend();
    final directory = await Directory.systemTemp.createTemp('synap-pages-');
    addTearDown(() => directory.delete(recursive: true));
    final main = FfiBackend(dataDir: directory.path);
    addTearDown(main.close);
    final directoryUpdates = StreamIterator(watchWorkspacePages(main));
    addTearDown(directoryUpdates.cancel);
    expect(
      await directoryUpdates.moveNext().timeout(const Duration(seconds: 5)),
      isTrue,
    );
    expect(directoryUpdates.current.map((p) => p.title), [
      '时间线',
      '今日',
      '待办',
    ]);

    final id = (await main.captureDraft('open'))['id'] as String;
    final draft = await aiDraftBackend(id);
    addTearDown(draft.close);
    final first = await draft.createEntity(workspacePageSchema, {
      'title': '记录列表',
      'projection': 'sys/timeline',
    });
    final second = await draft.createEntity(workspacePageSchema, {
      'title': '另一种排法',
      'projection': 'sys/timeline',
      'position': 10,
    });
    final staged = await readWorkspacePages(draft);
    expect(staged.map((p) => p.id), containsAllInOrder([first, second]));
    expect((await readWorkspacePages(main)).any((p) => p.id == first), isFalse);

    final preview = RangeStore(backend: draft, projection: workspacePages);
    final firstFrame = Completer<void>();
    preview.addListener(() {
      if (!preview.loading && !firstFrame.isCompleted) firstFrame.complete();
    });
    preview.start();
    try {
      await firstFrame.future.timeout(const Duration(seconds: 5));
      expect(preview.rows.map((row) => row.value['title']), contains('记录列表'));
    } finally {
      preview.dispose();
    }

    final review = await main.captureDraft('changeset', id);
    await main.applyReviewedDraft(id, review['root'] as String);
    expect(
      await directoryUpdates.moveNext().timeout(const Duration(seconds: 5)),
      isTrue,
    );
    expect(
      directoryUpdates.current.map((p) => p.id),
      staged.map((p) => p.id),
    );
    await main.callEntity(first, 'synap.workspace/Page@1', 'set_listed', {
      'listed': false,
    });
    expect(
      await directoryUpdates.moveNext().timeout(const Duration(seconds: 5)),
      isTrue,
    );
    expect(directoryUpdates.current.map((p) => p.id), isNot(contains(first)));
    expect(directoryUpdates.current.map((p) => p.id), contains(second));
  });
}
