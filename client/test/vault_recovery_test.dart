import 'dart:io';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter/material.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/vault_security_pane.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/ffi_backend.dart';
import 'package:synap_client/backend/vault_security_io.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test(
    'native vault protection survives restart and a lost platform key store',
    () async {
      FlutterSecureStorage.setMockInitialValues({});
      await initBundledBackend();
      final parent = await Directory.systemTemp.createTemp(
        'synap-recovery-client-',
      );
      addTearDown(() => parent.delete(recursive: true));
      final directory = '${parent.path}/vault';
      var backend = FfiBackend(dataDir: directory);
      addTearDown(() => backend.close());
      expect((await backend.status())['custody'], 'embedded');
      final entity = await backend
          .createEntity('synap.settings/model_service@1', {
            'base_url': 'https://example.test',
            'model': 'recovery-test',
            'api_key': 'test-only',
          });
      final before = await backend.getEntity(entity);
      final prepared = await prepareVaultProtection(directory);
      final code = prepared['recovery_code'] as String;
      await activateVaultProtection(
        directory,
        code,
        prepared['device_id'] as String,
        prepared['master_key'] as String,
      );
      expect((await backend.status())['custody'], 'external');
      await backend.close();
      backend = FfiBackend(dataDir: directory);
      expect(await backend.getEntity(entity), before);
      await verifyVaultRecovery(directory, code);
      final backup = '${parent.path}/backup';
      await backupVault(directory, code, backup);
      await backend.close();

      FlutterSecureStorage.setMockInitialValues({});
      backend = FfiBackend(dataDir: directory);
      await expectLater(backend.status(), throwsStateError);
      await backend.close();
      final restored = '${parent.path}/restored';
      await expectLater(
        restoreVault(backup, restored, 'wrong-code'),
        throwsA(anything),
      );
      expect(Directory(restored).existsSync(), isFalse);
      await restoreVault(backup, restored, code);
      backend = FfiBackend(dataDir: restored);
      expect(await backend.getEntity(entity), before);
      expect((await backend.status())['custody'], 'external');
    },
  );

  testWidgets('recovery setup requires re-entry before changing custody', (
    tester,
  ) async {
    await tester.runAsync(() async {
      FlutterSecureStorage.setMockInitialValues({});
      final parent = Directory.systemTemp.createTempSync('synap-recovery-ui-');
      final session = LiveSessionController(
        initialNodeUrl: '',
        initialMode: BackendMode.localFfi,
        initialLocalVaultDir: '${parent.path}/vault',
        autoConnect: false,
      );
      try {
        await session.connect();
        expect(session.error, isNull);
        await tester.pumpWidget(
          MaterialApp(
            theme: buildSynapThemeData(
              PlatformStyle.material,
              Brightness.light,
            ),
            home: Scaffold(
              body: SingleChildScrollView(
                child: SizedBox(
                  width: 360,
                  child: VaultSecurityPane(session: session),
                ),
              ),
            ),
          ),
        );
        await Future<void>.delayed(const Duration(milliseconds: 100));
        await tester.pump();
        await tester.tap(find.text('开启加密保护'));
        await Future<void>.delayed(const Duration(milliseconds: 100));
        await tester.pump();
        expect(find.text('已保存，继续验证'), findsOneWidget);
        final code = tester
            .widget<SelectableText>(find.byType(SelectableText))
            .data!;
        expect(
          (await vaultProtection(session.localVaultDir))['custody'],
          'embedded',
        );
        await tester.tap(find.text('已保存，继续验证'));
        await tester.pump();
        await tester.enterText(find.byType(TextField).first, 'wrong-code');
        await tester.tap(find.text('验证并启用保护'));
        await Future<void>.delayed(const Duration(milliseconds: 100));
        await tester.pump();
        expect(find.textContaining('请重新输入刚刚保存的恢复码'), findsOneWidget);
        expect(
          (await vaultProtection(session.localVaultDir))['custody'],
          'embedded',
        );
        await tester.enterText(find.byType(TextField).first, code);
        await tester.tap(find.text('验证并启用保护'));
        await Future<void>.delayed(const Duration(milliseconds: 300));
        await tester.pump();
        expect(find.text('密钥由库文件外部保管'), findsOneWidget);
        expect(tester.takeException(), isNull);
      } finally {
        await tester.pumpWidget(const SizedBox());
        await session.backend?.close();
        session.dispose();
        parent.deleteSync(recursive: true);
      }
    });
  });
}
