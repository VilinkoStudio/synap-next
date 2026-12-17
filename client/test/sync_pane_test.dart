import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/sync_peers.dart';
import 'package:synap_client/design/platform_style.dart';
import 'package:synap_client/design/synap_kit.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/settings_panes/sync_pane.dart';

class _FakeSyncPeers extends SyncPeers {
  _FakeSyncPeers([List<SyncPeer> initial = const []]) : _peers = [...initial];

  final List<SyncPeer> _peers;
  final List<({String? id, String url, String? apiKey})> saves = [];
  final List<({String id, bool enabled})> enabledChanges = [];
  final List<String> removed = [];
  final List<String> reconnected = [];

  int refreshes = 0;
  Completer<void>? refreshGate;

  @override
  bool busy = false;

  @override
  String? error;

  @override
  List<SyncPeer> get peers => List.unmodifiable(_peers);

  @override
  Future<void> refresh() async {
    refreshes++;
    final gate = refreshGate;
    if (gate != null) await gate.future;
  }

  @override
  Future<void> save({String? id, required String url, String? apiKey}) async {
    saves.add((id: id, url: url, apiKey: apiKey));
    final index = id == null ? -1 : _peers.indexWhere((peer) => peer.id == id);
    if (index < 0) {
      _peers.add(
        SyncPeer(
          id: 'peer-${_peers.length + 1}',
          url: url,
          state: SyncPeer.connecting,
          enabled: true,
          hasKey: apiKey != null && apiKey.isNotEmpty,
        ),
      );
    } else {
      final old = _peers[index];
      _peers[index] = SyncPeer(
        id: old.id,
        url: url,
        state: old.state,
        enabled: old.enabled,
        hasKey: apiKey == null
            ? (url == old.url && old.hasKey)
            : apiKey.isNotEmpty,
        message: old.message,
        retrySecs: old.retrySecs,
      );
    }
    notifyListeners();
  }

  @override
  Future<void> setEnabled(String id, bool enabled) async {
    enabledChanges.add((id: id, enabled: enabled));
    final index = _peers.indexWhere((peer) => peer.id == id);
    if (index < 0) throw const SyncPeerError('同步对端不存在');
    final old = _peers[index];
    _peers[index] = SyncPeer(
      id: old.id,
      url: old.url,
      state: enabled ? SyncPeer.connecting : SyncPeer.paused,
      enabled: enabled,
      hasKey: old.hasKey,
    );
    notifyListeners();
  }

  @override
  Future<void> remove(String id) async {
    removed.add(id);
    _peers.removeWhere((peer) => peer.id == id);
    notifyListeners();
  }

  @override
  Future<void> reconnect(String id) async {
    final peer = _peers.firstWhere(
      (peer) => peer.id == id,
      orElse: () => throw const SyncPeerError('同步对端不存在'),
    );
    if (!peer.enabled) throw const SyncPeerError('请先启用该同步对端');
    reconnected.add(id);
    notifyListeners();
  }
}

Widget _host(Widget child, {double width = 360}) {
  return MaterialApp(
    theme: buildSynapThemeData(PlatformStyle.material, Brightness.light),
    home: Scaffold(
      body: SingleChildScrollView(
        child: Align(
          alignment: Alignment.topLeft,
          child: SizedBox(width: width, child: child),
        ),
      ),
    ),
  );
}

const _url = 'ws://127.0.0.1:8787/v1/sync/ws';

void main() {
  testWidgets('窄布局完整呈现状态、错误重试与连接说明', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(id: 'live', url: _url, state: SyncPeer.live, enabled: true),
      SyncPeer(
        id: 'down',
        url: 'wss://relay.example.com/v1/sync/ws',
        state: SyncPeer.error,
        enabled: true,
        hasKey: true,
        message: '连接被拒绝：relay 未启动',
      ),
      SyncPeer(
        id: 'wait',
        url: 'ws://10.0.0.2:8787/v1/sync/ws',
        state: SyncPeer.retrying,
        enabled: true,
        retrySecs: 7,
      ),
    ]);
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null), width: 300),
    );
    await tester.pump();

    expect(tester.takeException(), isNull);
    expect(find.text('已连接'), findsOneWidget);
    expect(find.text('错误'), findsOneWidget);
    expect(find.text('等待重试'), findsOneWidget);
    expect(find.text('连接被拒绝：relay 未启动'), findsOneWidget);
    expect(find.text('自动重试间隔：7 秒'), findsOneWidget);
    expect(find.text('添加同步对端'), findsOneWidget);
    expect(find.textContaining('一个 relay 实例只服务一个库'), findsOneWidget);
    expect(find.textContaining('不含未应用的草稿'), findsOneWidget);
    expect(peers.refreshes, 1);
  });

  testWidgets('英文传输错误补充中文排查提示', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(
        id: 'auth',
        url: _url,
        state: SyncPeer.error,
        enabled: true,
        message: 'HTTP 401 Unauthorized',
      ),
      SyncPeer(
        id: 'path',
        url: _url,
        state: SyncPeer.error,
        enabled: true,
        message: 'HTTP 404 Not Found',
      ),
      SyncPeer(
        id: 'vault',
        url: _url,
        state: SyncPeer.retrying,
        enabled: true,
        message: 'relay did not accept all frames',
        retrySecs: 5,
      ),
    ]);
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null), width: 360),
    );
    await tester.pump();

    expect(find.text('提示：密钥校验失败：请检查 relay API Key 是否正确。'), findsOneWidget);
    expect(find.text('提示：地址可能不对：relay 同步端点通常为 /v1/sync/ws。'), findsOneWidget);
    expect(find.textContaining('请确认两端使用同一份库的内容密钥'), findsOneWidget);
  });

  testWidgets('定时刷新不叠加，离开后停止', (tester) async {
    final peers = _FakeSyncPeers();
    peers.refreshGate = Completer<void>();
    await tester.pumpWidget(
      _host(
        SyncPeerPanel(
          peers: peers,
          refreshInterval: const Duration(milliseconds: 20),
        ),
      ),
    );
    await tester.pump();
    expect(peers.refreshes, 1);

    await tester.pump(const Duration(milliseconds: 100));
    expect(peers.refreshes, 1, reason: '上一次刷新未完成时不得叠加');

    peers.refreshGate!.complete();
    peers.refreshGate = null;
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
    expect(peers.refreshes, greaterThanOrEqualTo(2));

    await tester.pumpWidget(const SizedBox());
    final count = peers.refreshes;
    await tester.pump(const Duration(milliseconds: 100));
    expect(peers.refreshes, count, reason: '面板关闭后必须停止轮询');
  });

  testWidgets('添加对端规范化地址并传递密钥', (tester) async {
    final peers = _FakeSyncPeers();
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null)),
    );

    await tester.tap(find.byKey(const ValueKey('sync-add')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).at(0), '127.0.0.1:8787');
    await tester.enterText(find.byType(TextField).at(1), 'relay-secret');
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();

    expect(peers.saves, hasLength(1));
    expect(peers.saves.single.id, isNull);
    expect(peers.saves.single.url, _url);
    expect(peers.saves.single.apiKey, 'relay-secret');
    expect(find.text(_url), findsOneWidget);
  });

  testWidgets('HTTP 地址在保存前被拒绝', (tester) async {
    final peers = _FakeSyncPeers();
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null)),
    );

    await tester.tap(find.byKey(const ValueKey('sync-add')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byType(TextField).at(0),
      'http://127.0.0.1:8790',
    );
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();

    expect(peers.saves, isEmpty);
    expect(find.textContaining('只支持 ws:// 或 wss://'), findsOneWidget);
  });

  testWidgets('编辑留空保持密钥，改地址必须重输或清除', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(
        id: 'peer-1',
        url: _url,
        state: SyncPeer.live,
        enabled: true,
        hasKey: true,
      ),
    ]);
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null)),
    );

    Future<void> openEditor() async {
      await tester.tap(find.byKey(const ValueKey('sync-edit-peer-1')));
      await tester.pumpAndSettle();
    }

    // 地址不变、密钥留空：保持原密钥。
    await openEditor();
    expect(find.byType(SynapCheckbox), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();
    expect(peers.saves.single.apiKey, isNull);
    expect(find.text(_url), findsOneWidget);

    // 换地址但密钥留空：拒绝保存，不把旧密钥转到新地址。
    await openEditor();
    await tester.enterText(
      find.byType(TextField).at(0),
      'ws://127.0.0.1:8788/v1/sync/ws',
    );
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();
    expect(peers.saves, hasLength(1));
    expect(find.text('地址已变更：请重新输入 API Key，或勾选「清除已保存的密钥」后再保存。'), findsOneWidget);

    // 重新输入密钥后允许保存。
    await tester.enterText(find.byType(TextField).at(1), 'new-secret');
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();
    expect(peers.saves, hasLength(2));
    expect(peers.saves.last.apiKey, 'new-secret');
    expect(peers.saves.last.url, 'ws://127.0.0.1:8788/v1/sync/ws');
  });

  testWidgets('显式勾选清除已保存密钥', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(
        id: 'peer-1',
        url: _url,
        state: SyncPeer.live,
        enabled: true,
        hasKey: true,
      ),
    ]);
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null)),
    );

    await tester.tap(find.byKey(const ValueKey('sync-edit-peer-1')));
    await tester.pumpAndSettle();
    await tester.tap(find.byType(SynapCheckbox));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pumpAndSettle();

    expect(peers.saves.single.apiKey, '');
  });

  testWidgets('开关暂停与恢复', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(id: 'peer-1', url: _url, state: SyncPeer.live, enabled: true),
    ]);
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null)),
    );

    await tester.tap(find.byType(SynapSwitch));
    await tester.pump();
    expect(peers.enabledChanges.last, (id: 'peer-1', enabled: false));
    expect(find.text('已暂停'), findsWidgets);

    await tester.tap(find.byType(SynapSwitch));
    await tester.pump();
    expect(peers.enabledChanges.last, (id: 'peer-1', enabled: true));
  });

  testWidgets('重连可用，移除需要确认', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(
        id: 'peer-1',
        url: _url,
        state: SyncPeer.error,
        enabled: true,
        message: '连接失败',
      ),
    ]);
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null)),
    );

    await tester.tap(find.byKey(const ValueKey('sync-reconnect-peer-1')));
    await tester.pump();
    expect(peers.reconnected, ['peer-1']);

    await tester.tap(find.byKey(const ValueKey('sync-remove-peer-1')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('sync-cancel-remove')));
    await tester.pumpAndSettle();
    expect(peers.removed, isEmpty);

    await tester.tap(find.byKey(const ValueKey('sync-remove-peer-1')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('sync-confirm-remove')));
    await tester.pumpAndSettle();
    expect(peers.removed, ['peer-1']);
    expect(find.textContaining('尚未配置同步对端'), findsOneWidget);
  });

  testWidgets('对话框打开时对端被移除则拒绝保存', (tester) async {
    final peers = _FakeSyncPeers(const [
      SyncPeer(id: 'peer-1', url: _url, state: SyncPeer.live, enabled: true),
    ]);
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null)),
    );

    await tester.tap(find.byKey(const ValueKey('sync-edit-peer-1')));
    await tester.pumpAndSettle();
    await peers.remove('peer-1');
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pump();

    expect(peers.saves, isEmpty);
    expect(find.text('该同步对端已被移除，请关闭后刷新列表。'), findsOneWidget);
  });

  testWidgets('编辑时控制器变为忙碌则阻止提交', (tester) async {
    final peers = _FakeSyncPeers();
    await tester.pumpWidget(
      _host(SyncPeerPanel(peers: peers, refreshInterval: null)),
    );

    await tester.tap(find.byKey(const ValueKey('sync-add')));
    await tester.pumpAndSettle();
    peers.busy = true;
    peers.notifyListeners();
    await tester.pump();
    await tester.enterText(find.byType(TextField).at(0), _url);
    await tester.tap(find.byKey(const ValueKey('sync-save')));
    await tester.pump();

    expect(peers.saves, isEmpty);
    expect(find.text('正在处理其他同步操作，请稍后重试。'), findsOneWidget);
  });
}
