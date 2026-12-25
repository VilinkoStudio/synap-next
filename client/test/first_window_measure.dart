// 客户端启动到首窗的真实耗时入口（不随 `flutter test` 默认套件运行）。
//
// 运行（在 client/ 下，-r expanded 便于看到 stdout 的耗时行）：
//   flutter test -r expanded test/first_window_measure.dart
//
// 使用真实 `SynapClientApp` 接线（与 lib/main.dart 相同）和真实 FFI 本地库，
// 不调用 main() 的默认库路径：真实临时卷，偏好和安全存储只在内存中。
//
// 准确边界：
// - 计时起点：测试把 `SynapClientApp` 交给 `pumpWidget` 之前（FRB 已在准备阶段
//   初始化，合成库已建好并关闭）。等价于真实 main() 里 `runApp` 前的最后一刻。
// - 首窗终点：默认时间线的首行标题已绘制，且可以点击。另记应用挂载第一帧，
//   便于区分空壳和可用内容。
// - 交互终点：点击首行、真实 `getEntity` 等调用完成，详情页正文出现且详情页
//   当前实体与首行实体一致；总耗时到此处为止。
// - 不含：Flutter 引擎/Dart VM 启动、原生库加载、系统偏好读取、合成库准备、
//   系统首帧合成器与窗口显示、真实屏幕刷新率；测试绑定按显式 pump 出帧，
//   不是 VSYNC 连续出帧，也不代表 release/profile 包或 OS 冷启动。
import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/ffi_backend.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/main.dart' show SynapClientApp;
import 'package:synap_client/scene/live_host_views.dart';
import 'package:synap_client/shell/app_shell.dart';
import 'package:synap_client/store/device_workspaces.dart';
import 'package:synap_client/store/ui_settings.dart';

const _projection = 'sys/timeline';
const _recordCount = 32;

String _ms(Duration duration) =>
    (duration.inMicroseconds / Duration.microsecondsPerMillisecond)
        .toStringAsFixed(1);

/// 等待会话进入首个非空投影窗口，事件驱动，不空转轮询。
Future<void> _waitForFirstWindow(LiveSessionController session) async {
  bool ready() {
    final viewport = session.workspace.viewport;
    final store = viewport.store;
    return !session.connecting &&
        session.backend != null &&
        viewport.currentPage != null &&
        store != null &&
        store.rows.isNotEmpty;
  }

  final done = Completer<void>();
  void check() {
    if (done.isCompleted) return;
    final error = session.error;
    if (error != null) {
      done.completeError(StateError('连接失败：$error'));
    } else if (ready()) {
      done.complete();
    }
  }

  session.addListener(check);
  try {
    check();
    await done.future.timeout(const Duration(seconds: 15));
  } finally {
    session.removeListener(check);
  }
}

/// 显式出帧，等待真实异步结果画到指定控件上。
Future<void> _pumpUntil(
  WidgetTester tester,
  bool Function() ready, {
  required String description,
  Duration timeout = const Duration(seconds: 10),
}) async {
  final elapsed = Stopwatch()..start();
  while (!ready()) {
    if (elapsed.elapsed > timeout) {
      fail('等待超时：$description（${elapsed.elapsedMilliseconds} ms）');
    }
    await tester.pump(const Duration(milliseconds: 4));
  }
}

void main() {
  // 真实时钟、真实异步，不用 AutomatedTestWidgetsFlutterBinding 的虚拟帧时钟。
  final binding = LiveTestWidgetsFlutterBinding.ensureInitialized();
  binding.framePolicy = LiveTestWidgetsFlutterBindingFramePolicy.onlyPumps;

  testWidgets('客户端启动到非空首窗并点开首条记录', (tester) async {
    FlutterSecureStorage.setMockInitialValues({});
    SharedPreferences.setMockInitialValues({});
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);

    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    await binding.setSurfaceSize(const Size(1440, 900));
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    addTearDown(() => binding.setSurfaceSize(null));

    final tempRoot = await Directory.systemTemp.createTemp(
      'synap-first-window-',
    );
    addTearDown(() => tempRoot.delete(recursive: true));

    // 准备阶段（不计时）：初始化真实桥、在临时目录建立合成库并写入 32 条记录。
    await initBundledBackend();
    final vaultDir = Directory(
      '${tempRoot.path}${Platform.pathSeparator}vault',
    );
    final notes = <String, ({String title, String body})>{};
    final seed = FfiBackend(dataDir: vaultDir.path);
    try {
      await seed.status();
      for (var i = 1; i <= _recordCount; i++) {
        final title = '隔离测量记录 $i';
        final body = '隔离测量正文 $i：仅写入临时目录的合成数据。';
        final id = await seed.createEntity('synap.workspace/note@1', {
          'title': title,
          'text': body,
        });
        notes[id] = (title: title, body: body);
      }
    } finally {
      await seed.close();
    }

    // 隔离本机偏好：只登记这份临时库为当前工作区，不碰默认的 client-vault。
    final settings = await UiSettings.open();
    final workspace = makeWorkspace(
      mode: BackendMode.localFfi,
      location: vaultDir.path,
      name: '隔离测量库',
    )!;
    await saveDeviceWorkspaces(settings, [workspace], workspace.id);

    final total = Stopwatch()..start();
    await tester.pumpWidget(
      SynapClientApp(
        settings: settings,
        nodeUrl: 'http://127.0.0.1:1',
        initialStyle: PlatformStyle.linux,
        initialBackendMode: BackendMode.localFfi,
      ),
    );

    final firstFrame = total.elapsed;
    final shellFinder = find.byType(SynapAppShell);
    await _pumpUntil(
      tester,
      () => shellFinder.evaluate().isNotEmpty,
      description: '桌面壳挂载',
    );
    final session = tester.widget<SynapAppShell>(shellFinder).liveSession;
    addTearDown(() async => session.backend?.close());
    await _waitForFirstWindow(session);
    final viewport = session.workspace.viewport;
    final rows = viewport.store!.rows;
    final top = rows.first.value as Map;
    final entityId = (top['id'] as Map)[r'$ref'] as String;
    final note = notes[entityId];
    expect(note, isNotNull, reason: '首行必须来自临时库，实际为 $top');
    final title = find
        .descendant(
          of: find.byType(LiveProjectionView),
          matching: find.text(note!.title),
        )
        .hitTestable();
    await tester.pump();
    await _pumpUntil(
      tester,
      () => title.evaluate().isNotEmpty,
      description: '首行可点击：${note.title}',
    );
    final startup = total.elapsed;
    expect(viewport.currentPage?.projection, _projection);
    expect(session.currentWorkspace.id, workspace.id);
    expect(title, findsOneWidget);
    expect(tester.takeException(), isNull);

    // 正文在列表摘要中也可能出现，必须限定在新打开的实体详情页内。
    final detail = find.descendant(
      of: find.byType(LiveEntityPageView),
      matching: find.text(note.body, findRichText: true),
    );
    final interaction = Stopwatch()..start();
    await tester.tap(title);
    await _pumpUntil(
      tester,
      () =>
          viewport.currentEntityId == entityId && detail.evaluate().isNotEmpty,
      description: '首行对应的实体详情正文出现',
    );
    final tapToDetail = interaction.elapsed;
    final totalToDetail = total.elapsed;
    expect(detail, findsWidgets);
    expect(tester.takeException(), isNull);

    stdout.writeln(
      'client-first-window: '
      'startup_to_first_frame_ms=${_ms(firstFrame)} '
      'startup_to_first_nonempty_ms=${_ms(startup)} '
      'tap_to_detail_ms=${_ms(tapToDetail)} '
      'startup_to_verified_detail_ms=${_ms(totalToDetail)} '
      'projection=$_projection rows=${rows.length} '
      'records=$_recordCount surface=1440x900 style=linux',
    );

    // 先关库再卸载，确保临时目录删除前真实卷文件锁已释放。
    await session.backend!.close();
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
