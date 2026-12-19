import 'dart:io';
import 'package:flutter/material.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/vault_library_pane.dart';
import 'package:synap_client/shell/vault_data_pane.dart';
import 'package:synap_client/shell/vault_diagnostics_pane.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/diagnostic_report.dart';
import 'package:synap_client/backend/live_session.dart';
import 'package:synap_client/backend/vault_maintenance_io.dart';
import 'package:synap_client/store/ui_settings.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test(
    'local management preserves the working library after a failed switch',
    () async {
      FlutterSecureStorage.setMockInitialValues({});
      SharedPreferences.setMockInitialValues({});
      await initBundledBackend();
      final temp = await Directory.systemTemp.createTemp('synap-management-');
      final preferences = await UiSettings.open();
      final first = '${temp.path}/first';
      final second = '${temp.path}/second';
      await maintainVault(first, 'create', argument: 'First');
      final session = LiveSessionController(
        initialNodeUrl: '',
        initialMode: BackendMode.localFfi,
        initialLocalVaultDir: first,
        settings: preferences,
        autoConnect: false,
      );
      addTearDown(() async {
        await session.backend?.close();
        session.dispose();
        await temp.delete(recursive: true);
      });
      await session.switchMode(BackendMode.localFfi, localVaultDir: first);
      expect(session.serverName, 'First');
      final id = await session.backend!
          .createEntity('synap.settings/model_service@1', {
            'base_url': 'https://example.test',
            'model': 'portable',
            'api_key': 'private-test-key',
          });
      final source = '${temp.path}/export';
      await maintainVault(first, 'export', argument: source);
      await expectLater(
        maintainVault(first, 'export', argument: source),
        throwsA(anything),
      );
      final backup = '${temp.path}/backup';
      await maintainVault(first, 'backup', argument: backup);
      await maintainVault(backup, 'restore', destination: second);
      await session.switchMode(BackendMode.localFfi, localVaultDir: second);
      expect(
        (await session.backend!.getEntity(id))['fields']['model'],
        'portable',
      );
      expect(
        session.workspaces.map((item) => item.location),
        containsAll([first, second]),
      );
      expect(session.currentWorkspace.location, second);
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((request) {
        request.response.statusCode = 503;
        request.response.close();
      });
      addTearDown(() => server.close(force: true));
      await expectLater(
        session.switchMode(
          BackendMode.remoteHttp,
          nodeUrl: 'http://127.0.0.1:${server.port}',
        ),
        throwsStateError,
      );
      expect(session.mode, BackendMode.localFfi);
      expect(session.localVaultDir, second);
      expect(session.error, isNull);
      expect(session.currentWorkspace.location, second);
      expect(session.currentWorkspace.mode, BackendMode.localFfi);
      expect(
        session.workspaces.any(
          (item) => item.location.contains('127.0.0.1:${server.port}'),
        ),
        isFalse,
      );
      expect(
        (await session.backend!.getEntity(id))['fields']['model'],
        'portable',
      );
      final firstEntry = session.workspaces.firstWhere(
        (item) => item.location == first,
      );
      await session.removeWorkspace(firstEntry);
      await maintainVault(first, 'inspect');
      await session.switchMode(BackendMode.localFfi, localVaultDir: first);
      expect(
        (await session.backend!.getEntity(id))['fields']['model'],
        'portable',
      );
      await session.switchMode(BackendMode.localFfi, localVaultDir: second);
      await Directory(first).delete(recursive: true);
      await expectLater(session.switchWorkspace(firstEntry), throwsStateError);
      expect(Directory(first).existsSync(), isFalse);
      expect(session.currentWorkspace.location, second);
      final missing = '${temp.path}/missing';
      await expectLater(maintainVault(missing, 'inspect'), throwsA(anything));
      expect(Directory(missing).existsSync(), isFalse);
      final preview = await maintainVault(second, 'import', argument: source);
      expect(preview['errors'], isEmpty);
      await maintainVault(
        second,
        'discard',
        argument: preview['draft'] as String,
      );
    },
  );

  test(
    'diagnostic report excludes paths, endpoint credentials and raw issues',
    () {
      final report = diagnosticReport(
        appVersion: '1.0+1',
        platform: 'linux',
        mode: 'localFfi',
        connected: true,
        status: {
          'server_name': 'private',
          'root': 'private',
          'custody': 'embedded',
        },
        local: {
          'name': 'private',
          'path': '/home/private',
          'engine_version': '0.1.0',
        },
        catalog: {
          'plugins': [
            {'source': 'private'},
          ],
          'issues': ['private api key'],
          'schemas': [],
        },
      );
      expect(report.toString(), isNot(contains('private')));
      expect(report['issues'], 1);
      expect(report['plugins'], 1);
    },
  );
  testWidgets('library, data and diagnostics fit a narrow settings panel', (
    tester,
  ) async {
    await tester.runAsync(() async {
      PackageInfo.setMockInitialValues(
        appName: 'Synap',
        packageName: 'synap',
        version: '0.1.0',
        buildNumber: '1',
        buildSignature: '',
      );
      final parent = Directory.systemTemp.createTempSync(
        'synap-management-ui-',
      );
      final session = LiveSessionController(
        initialNodeUrl: '',
        initialMode: BackendMode.localFfi,
        initialLocalVaultDir: '${parent.path}/vault',
        autoConnect: false,
      );
      try {
        await session.connect();
        expect(session.error, isNull);
        for (final pane in <Widget>[
          VaultLibraryPane(session: session),
          VaultDataPane(session: session),
          VaultDiagnosticsPane(session: session),
        ]) {
          await tester.pumpWidget(
            MaterialApp(
              theme: buildSynapThemeData(
                PlatformStyle.material,
                Brightness.light,
              ),
              home: Scaffold(
                body: SingleChildScrollView(
                  child: SizedBox(width: 320, child: pane),
                ),
              ),
            ),
          );
          // Native reads finish on the real clock inside runAsync.
          final loading = find.byType(LinearProgressIndicator);
          final elapsed = Stopwatch()..start();
          while (loading.evaluate().isNotEmpty &&
              elapsed.elapsed < const Duration(seconds: 5)) {
            await Future<void>.delayed(const Duration(milliseconds: 10));
            await tester.pump();
          }
          expect(loading, findsNothing);
          expect(tester.takeException(), isNull);
        }
        expect(find.textContaining('应用版本'), findsOneWidget);
        expect(find.textContaining('0.1.0+1'), findsOneWidget);
      } finally {
        await tester.pumpWidget(const SizedBox());
        await session.backend?.close();
        session.dispose();
        parent.deleteSync(recursive: true);
      }
    });
  });
}
