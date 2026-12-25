import 'dart:async';
import 'dart:io';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_bridge_io.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/ffi_backend.dart';
import 'package:synap_client/backend/demo_preset.dart';
import 'package:synap_client/backend/record_actions.dart';
import 'package:synap_client/backend/workspace_controller.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/store/range_store.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() async {
    FlutterSecureStorage.setMockInitialValues({});
    await initBundledBackend();
  });

  test('情景按页面固定；隐藏保留成员，带前缀的页面只显示自己的集合', () async {
    final directory = await Directory.systemTemp.createTemp('synap-context-');
    addTearDown(() => directory.delete(recursive: true));
    final main = FfiBackend(dataDir: directory.path);
    addTearDown(main.close);
    final workspace = WorkspaceController();
    addTearDown(workspace.dispose);
    final catalog = await main.catalog();
    await workspace.bind(
      main,
      [for (final p in catalog['projections']) p['name'] as String],
      protectedPages: (catalog['protected_pages'] as List).cast<String>(),
      initialPage: null,
      remember: (_) {},
      onDirectoryChanged: () {},
      onError: (error) => fail('$error'),
    );
    Future<void> until(bool Function() ready) async {
      if (ready()) return;
      final result = Completer<void>();
      void check() {
        if (!result.isCompleted && ready()) result.complete();
      }

      workspace.addListener(check);
      try {
        await result.future.timeout(const Duration(seconds: 5));
      } finally {
        workspace.removeListener(check);
      }
    }

    final original = workspace.pages.map((p) => p.id).toList();
    final other = await main.createEntity(workspaceContextSchema, {
      'title': '不固定',
    });
    final otherMember = await QuickRecord.record.save(
      main,
      '别处的记录',
      contextId: other,
    );
    await workspace.createContext(title: '雨天');
    await until(
      () =>
          workspace.currentPage?.title == '雨天' &&
          workspace.pages.length > original.length,
    );
    final page = workspace.currentPage!;
    expect(workspace.pages.map((p) => p.id), [...original, page.id]);
    expect(workspace.allPages.any((p) => p.entityId == other), isFalse);
    final context = await workspace.resolveCaptureContext();
    expect(context, page.entityId);
    expect(context, isNot(page.id));
    final member = await QuickRecord.record.save(
      main,
      '听雨',
      contextId: context,
    );
    workspace.openEntity(member);
    expect(await workspace.resolveCaptureContext(), isNull);
    await workspace.setPageListed(page.id, false);
    await until(
      () =>
          !workspace.pages.any((p) => p.id == page.id) &&
          workspace.currentPage?.listed == false,
    );
    expect(workspace.currentEntityId, member);
    await workspace.pinEntity(context!, '雨天');
    await until(
      () => workspace.pages.last.id == page.id && workspace.currentPage!.listed,
    );
    await until(() => workspace.groupOf(page) == PageGroup.contexts);
    await workspace.pinEntity(other, '另一个入口');
    await until(
      () => workspace.pages.any(
        (p) =>
            p.entityId == other && workspace.groupOf(p) == PageGroup.contexts,
      ),
    );
    final peer = workspace.pages.singleWhere((p) => p.entityId == other);
    await workspace.moveWithinGroup(page.id, peer.id);
    await until(() => workspace.pages.last.id == page.id);
    await workspace.renamePage(page.id, '入口别名');
    await until(() => workspace.currentPage?.title == '入口别名');
    expect(await workspace.supportsPageIcons(), isTrue);
    await workspace.setPageIcon(page.id, 'star');
    await until(() => workspace.currentPage?.icon == 'star');
    final target = await main.getEntity(context);
    expect(target['traits']['std/Titled@1']['title'], '雨天');
    expect(workspace.contextTitle(context), '雨天');
    expect(target['traits']['std/Context@1']['members'], [
      {r'$ref': member},
    ]);
    expect(workspace.currentEntityId, member);
    final filtered = await main.createEntity(workspacePageSchema, {
      'title': '雨天的成员',
      'projection': 'synap.workspace/members',
      'prefix': [
        {r'$ref': context},
      ],
    });
    await until(() => workspace.pageById(filtered) != null);
    workspace.selectPage(filtered);
    expect(workspace.groupOf(workspace.pageById(filtered)!), PageGroup.views);
    expect(workspace.currentEntityId, isNull);
    expect(await workspace.resolveCaptureContext(), isNull);
    await until(() => workspace.store?.loading == false);
    expect(workspace.store!.rows.single.value['id'], {r'$ref': member});
    await workspace.pinEntity(member, '听雨');
    await until(() => workspace.allPages.any((p) => p.entityId == member));
    workspace.selectPage(
      workspace.allPages.singleWhere((p) => p.entityId == member).id,
    );
    expect(await workspace.resolveCaptureContext(), isNull);
    final pinned = workspace.currentPage!;
    await workspace.setPageIcon(pinned.id, 'context');
    await until(() => workspace.currentPage?.icon == 'context');
    expect(workspace.groupOf(workspace.currentPage!), PageGroup.pinned);
    expect(await workspace.resolveCaptureContext(), isNull);
    expect(workspace.canDelete(original.first), isFalse);
    await expectLater(workspace.deleteEntity(original.first), throwsStateError);
    await expectLater(main.deleteEntity(original.first), throwsA(anything));
    await workspace.deleteEntity(filtered);
    await until(() => workspace.pageById(filtered) == null);
    expect((await main.getEntity(context))['deleted'], isFalse);
    await main.callEntity(other, 'std/Context@1', 'add_member', {
      'member': {r'$ref': member},
    });
    Future<List<String>> members(String id) async {
      final entity = await main.getEntity(id);
      final refs = entity['traits']['std/Context@1']['members'] as List;
      return [for (final ref in refs) ref[r'$ref'] as String];
    }

    await workspace.removeFromContext(context, member);
    expect(await members(context), isEmpty);
    expect(await members(other), unorderedEquals([otherMember, member]));
    expect((await main.getEntity(member))['deleted'], isFalse);
    await main.callEntity(context, 'std/Context@1', 'add_member', {
      'member': {r'$ref': member},
    });
    await workspace.deleteEntity(member);
    await until(() => workspace.pageById(pinned.id) == null);
    expect(workspace.currentPage?.id, isNot(pinned.id));
    expect((await main.getEntity(member))['deleted'], isTrue);
    expect(await members(context), isEmpty);
    expect(await members(other), [otherMember]);
    await workspace.deleteEntity(context);
    await until(() => workspace.pageById(page.id) == null);
    expect((await main.getEntity(other))['deleted'], isFalse);
    await DemoPreset.seed(main);
    await DemoPreset.seed(main);
    final pages = await readWorkspacePages(main);
    expect(
      pages.where((p) => p.title == DemoPreset.contextTitle).single.entityId,
      isNotNull,
    );
  });

  test('草稿预览、目录订阅和页面 ID 使用同一份库', () async {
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
    expect(directoryUpdates.current.map((p) => p.title), ['最近', '今日', '待办']);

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
    expect(directoryUpdates.current.map((p) => p.id), staged.map((p) => p.id));
    await main.callEntity(first, workspacePageTrait, 'set_listed', {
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
