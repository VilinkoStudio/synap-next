import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart' show Listenable;
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/ai_bridge_io.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/ffi_backend.dart';
import 'package:synap_client/backend/demo_preset.dart';
import 'package:synap_client/backend/record_actions.dart';
import 'package:synap_client/backend/synap_backend.dart';
import 'package:synap_client/backend/workspace_controller.dart';
import 'package:synap_client/backend/workspace_pages.dart';
import 'package:synap_client/store/range_store.dart';

Future<String> _record(SynapBackend backend, String text, [String? context]) =>
    createInScene(
      backend,
      QuickRecord.record.schema,
      QuickRecord.record.args(text),
      context,
    );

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
    final viewport = workspace.viewport;
    final changes = Listenable.merge([workspace, viewport]);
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

      changes.addListener(check);
      try {
        await result.future.timeout(const Duration(seconds: 5));
      } finally {
        changes.removeListener(check);
      }
    }

    final original = workspace.pages.map((p) => p.id).toList();
    final other = await main.createEntity(workspaceContextSchema, {
      'title': '不固定',
    });
    final otherMember = await _record(main, '别处的记录', other);
    await viewport.createContext(title: '雨天');
    await until(
      () =>
          viewport.currentPage?.title == '雨天' &&
          workspace.pages.length > original.length,
    );
    final page = viewport.currentPage!;
    expect(workspace.pages.map((p) => p.id), [...original, page.id]);
    expect(workspace.allPages.any((p) => p.entityId == other), isFalse);
    final context = await viewport.resolveCaptureContext();
    expect(context, page.entityId);
    expect(context, isNot(page.id));
    final member = await _record(main, '听雨', context);
    viewport.openEntity(member);
    expect(await viewport.resolveCaptureContext(), isNull);
    await workspace.setPageListed(page.id, false);
    await until(
      () =>
          !workspace.pages.any((p) => p.id == page.id) &&
          viewport.currentPage?.listed == false,
    );
    expect(viewport.currentEntityId, member);
    await workspace.pinEntity(context!, '雨天');
    await until(
      () => workspace.pages.last.id == page.id && viewport.currentPage!.listed,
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
    await until(() => viewport.currentPage?.title == '入口别名');
    expect(await workspace.supportsPageIcons(), isTrue);
    await workspace.setPageIcon(page.id, 'star');
    await until(() => viewport.currentPage?.icon == 'star');
    final target = await main.getEntity(context);
    expect(target['traits']['std/Titled@1']['title'], '雨天');
    expect(workspace.contextTitle(context), '雨天');
    expect(target['traits']['std/Context@1']['members'], [
      {r'$ref': member},
    ]);
    expect(viewport.currentEntityId, member);
    final filtered = await main.createEntity(workspacePageSchema, {
      'title': '雨天的成员',
      'projection': 'synap.workspace/members',
      'prefix': [
        {r'$ref': context},
      ],
    });
    await until(() => workspace.pageById(filtered) != null);
    viewport.selectPage(filtered);
    expect(workspace.groupOf(workspace.pageById(filtered)!), PageGroup.views);
    expect(viewport.currentEntityId, isNull);
    expect(await viewport.resolveCaptureContext(), isNull);
    await until(() => viewport.store?.loading == false);
    expect(viewport.store!.rows.single.value['id'], {r'$ref': member});
    await workspace.pinEntity(member, '听雨');
    await until(() => workspace.allPages.any((p) => p.entityId == member));
    viewport.selectPage(
      workspace.allPages.singleWhere((p) => p.entityId == member).id,
    );
    expect(await viewport.resolveCaptureContext(), isNull);
    final pinned = viewport.currentPage!;
    await workspace.setPageIcon(pinned.id, 'context');
    await until(() => viewport.currentPage?.icon == 'context');
    expect(workspace.groupOf(viewport.currentPage!), PageGroup.pinned);
    expect(await viewport.resolveCaptureContext(), isNull);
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
    expect(viewport.currentPage?.id, isNot(pinned.id));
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

  test('同一页的两个视口独立浏览，共享更名、删除和切库', () async {
    final directory = await Directory.systemTemp.createTemp('synap-viewport-');
    addTearDown(() => directory.delete(recursive: true));
    final backend = FfiBackend(dataDir: directory.path);
    addTearDown(backend.close);
    final workspace = WorkspaceController();
    addTearDown(workspace.dispose);
    final remembered = <String>[];
    final catalog = await backend.catalog();
    Future<void> bind() => workspace.bind(
      backend,
      [for (final p in catalog['projections']) p['name'] as String],
      protectedPages: (catalog['protected_pages'] as List).cast<String>(),
      initialPage: null,
      remember: remembered.add,
      onDirectoryChanged: () {},
      onError: (error) => fail('$error'),
    );
    await bind();
    final left = workspace.viewport;
    final right = WorkspaceViewport(workspace);
    addTearDown(right.dispose);
    final page = left.currentPage!;
    final originalStore = left.store!;
    expect(right.currentPage, page);
    expect(right.store, isNot(same(originalStore)));
    expect(right.binding, isNot(same(left.binding)));
    final leftOrigin = left.origin;
    final rightOrigin = right.origin;
    right.selectPage(workspace.pages.last.id);
    right.selectPage(page.id);
    expect(remembered, isEmpty);
    expect(leftOrigin.isCurrent, isTrue);
    expect(rightOrigin.isCurrent, isFalse);
    expect(left.store, same(originalStore));
    right.setProjectionLens('card');
    expect(right.projectionLens, 'card');
    expect(left.projectionLens, isNot('card'));

    final note = await _record(backend, '原文');
    final other = await _record(backend, '注解');
    left.openEntity(note);
    right.openEntity(note);
    final detail = right.origin;
    left.popToRoot();
    expect(right.currentEntityId, note);
    expect(detail.isCurrent, isTrue);
    left.openEntity(note);
    right.openEntity(other);
    final beforeRename = right.origin;
    final renamed = Completer<void>();
    void watchTitle() {
      if (!renamed.isCompleted && right.currentPage?.title == '起点') {
        renamed.complete();
      }
    }

    right.addListener(watchTitle);
    await workspace.renamePage(page.id, '起点');
    await renamed.future.timeout(const Duration(seconds: 5));
    right.removeListener(watchTitle);
    expect(left.currentPage?.title, '起点');
    expect(left.store, same(originalStore));
    expect(beforeRename.isCurrent, isTrue);
    expect(left.currentEntityId, note);
    expect(right.currentEntityId, other);
    await workspace.deleteEntity(note);
    expect(left.entityStack, isEmpty);
    expect(right.entityStack, [other]);
    final binding = right.binding;
    final old = right.origin;
    await workspace.unbind();
    expect(right.store, isNull);
    expect(left.currentPage, isNull);
    await bind();
    expect(right.currentPage?.id, page.id);
    expect(right.currentEntityId, isNull);
    expect(old.isCurrent, isFalse);
    expect(right.binding, isNot(same(binding)));
    expect(left.store, isNot(same(originalStore)));
    final temporary = WorkspaceViewport(workspace);
    final discarded = temporary.origin;
    temporary.dispose();
    expect(discarded.isCurrent, isFalse);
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
