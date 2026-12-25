import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:synap_client/backend/sync_peers.dart';
import 'package:synap_client/backend/sync_pool.dart';
import 'package:synap_client/design/synap_tokens.dart';
import 'package:synap_client/shell/sync/sync_report.dart';
import 'package:synap_client/shell/sync/sync_words.dart';

import 'sync_fakes.dart';

/// 从内核源码里取出它会说的全部代码，新加一个而没有配话就会在这里失败。
Iterable<String> _codes(String file, RegExp pattern) => pattern
    .allMatches(File('../crates/$file').readAsStringSync())
    .map((match) => match[1]!);

void main() {
  group('每个内核代码都有自己的话', () {
    test('设备直连', () {
      final codes = _codes(
        'synap-pool/src/trouble.rs',
        RegExp(r'^    [A-Z]\w+ = "([a-z_]+)"', multiLine: true),
      ).toList();
      expect(codes, hasLength(greaterThan(20)));
      final unknown = troubleWords('no such code');
      for (final code in codes) {
        // 请求本身不成立是程序写错了，没有什么可以对用户说。
        final matcher = code == 'request' ? equals(unknown) : isNot(unknown);
        expect(troubleWords(code), matcher, reason: code);
      }
    });

    test('中继', () {
      final codes = _codes(
        'synap-net/src/fault.rs',
        RegExp(r'^            Self::\w+ => "([a-z_]+)"', multiLine: true),
      ).toList();
      expect(codes, hasLength(greaterThan(8)));
      for (final code in codes) {
        expect(
          relayTroubleWords(code),
          isNot(relayTroubleWords('no such code')),
          reason: code,
        );
      }
    });
  });

  group('一台设备', () {
    test('不在线是平常的事，说得出确认到哪', () {
      final aligned = deviceWords(absentLaptop(behind: 0), now: noon);
      expect(aligned.line, '离线，这里的内容它都有了');
      expect(aligned.detail, '今天 12:30 确认。');
      expect(aligned.tone, SynapTone.neutral);

      final behind = deviceWords(absentLaptop(behind: 1234), now: noon);
      expect(behind.line, '离线，有 1,234 处改动还没确认它收到');
      expect(behind.tone, SynapTone.neutral);
      final vague = deviceWords(absentLaptop(exact: false), now: noon);
      expect(vague.line, contains('至少 3 处'));
    });

    test('没有凭据的时候不说已同步', () {
      const met = PoolDevice(
        id: 'x',
        name: 'X',
        contact: PoolContact.present,
        exchange: (stage: ExchangeStage.settled, progress: null),
      );
      expect(deviceWords(met).line, '在线，正在核对');
      expect(deviceWords(met).tone, isNot(SynapTone.ok));
      const never = PoolDevice(id: 'x', name: 'X', contact: PoolContact.never);
      expect(deviceWords(never).line, '还没和这台设备直接碰过面');
      const granted = PoolDevice(
        id: 'x',
        name: 'X',
        contact: PoolContact.granted,
      );
      expect(deviceWords(granted).line, contains('已批准'));
    });

    test('数得出来才带进度', () {
      PoolDevice sending(Progress? progress) => PoolDevice(
        id: 'x',
        name: 'X',
        contact: PoolContact.present,
        exchange: (stage: ExchangeStage.sending, progress: progress),
      );
      expect(deviceWords(sending(null)).line, '在线，正在把改动交给它');
      expect(
        deviceWords(sending((done: 2, total: 9))).line,
        '在线，正在把改动交给它 2 / 9',
      );
    });
  });

  group('整份资料库', () {
    test('一句话说清要不要做什么', () {
      String title(PoolSnapshot pool) => overviewWords(pool).title;
      expect(title(poolWith(const [])), '这份资料库只在这台设备上');
      expect(title(poolWith([alignedPhone()])), '这里的内容，其他设备都有了');
      expect(
        title(poolWith([alignedPhone(), absentLaptop()])),
        '改动都存好了，等 Laptop 上线',
      );
      expect(title(poolWith([absentLaptop()], paused: true)), '设备同步已暂停');
      final broken = PoolDevice(
        id: 'x',
        name: '平板',
        contact: PoolContact.away,
        trouble: 'version',
      );
      final stuck = overviewWords(poolWith([alignedPhone(), broken]));
      expect(stuck.title, '平板需要看一下');
      expect(stuck.tone, SynapTone.warn);
      final deaf = overviewWords(poolWith([alignedPhone()], trouble: 'listen'));
      expect(deaf.remedy, SyncRemedy.retry);
    });

    test('一台离线的设备不会让整体变成问题', () {
      for (final device in [
        absentLaptop(),
        absentLaptop(exact: false),
        const PoolDevice(id: 'x', name: 'X', contact: PoolContact.never),
        const PoolDevice(id: 'x', name: 'X', contact: PoolContact.dialing),
      ]) {
        final words = overviewWords(poolWith([alignedPhone(), device]));
        expect(words.tone, SynapTone.neutral);
        expect(words.remedy, SyncRemedy.none);
      }
    });

    test('西文名字两边留空格，中文名字不留', () {
      PoolPairing with_(String name) => PoolPairing(
        step: PairingStep.waiting,
        outgoing: true,
        peerName: name,
      );
      expect(pairingWords(with_('Phone')).title, '等 Phone 也确认');
      expect(pairingWords(with_('手机')).title, '等手机也确认');
      expect(pairingWords(with_('小王的 Mac')).title, '等小王的 Mac 也确认');
      expect(pairingWords(with_('')).title, '等那台设备也确认');
    });
  });

  group('中继', () {
    SyncPeer relay(
      String state, {
      String? trouble,
      int? behind,
      DateTime? alignedAt,
    }) => SyncPeer(
      id: 'r',
      url: 'wss://relay.example.com/v1/sync/ws',
      state: state,
      enabled: true,
      trouble: trouble,
      behind: behind,
      alignedAt: alignedAt,
    );

    test('自己会好的不提醒，要动手的才提醒', () {
      final down = relayWords(
        relay(SyncPeer.retrying, trouble: 'unreachable', behind: 4),
      );
      expect(down.tone, SynapTone.neutral);
      expect(down.detail, contains('有 4 处改动还没交给它'));
      for (final code in ['unauthorized', 'foreign', 'not_a_relay', 'tls']) {
        final words = relayWords(relay(SyncPeer.retrying, trouble: code));
        expect(words.tone, SynapTone.warn, reason: code);
      }
    });

    test('只说密文交到，不说别的设备收到', () {
      final live = relayWords(relay(SyncPeer.live, alignedAt: noon), now: noon);
      expect(live.line, '已经交给它最新内容');
      expect('${live.line}${live.detail}', isNot(contains('设备')));
    });
  });

  test('时间写成绝对的', () {
    expect(momentWords(noon, now: noon), '今天 12:30');
    expect(
      momentWords(noon, now: noon.add(const Duration(hours: 13))),
      '昨天 12:30',
    );
    expect(
      momentWords(noon, now: DateTime(2026, 12, 29, 1)),
      '12 月 25 日 12:30',
    );
    expect(momentWords(noon, now: DateTime(2027, 3, 1)), '2026 年 12 月 25 日');
  });

  test('诊断里只有代码、计数、时间和短标识', () {
    final text = syncReport(
      app: 'test',
      now: noon,
      pool: withPairing(
        poolWith([
          alignedPhone(),
          absentLaptop(exact: false),
          const PoolDevice(
            id: 'abcdefghijklmnop',
            name: '妈妈的平板',
            contact: PoolContact.away,
            trouble: 'identity',
          ),
        ]),
        const PoolPairing(
          step: PairingStep.confirm,
          outgoing: true,
          peerName: '访客',
          code: '482913',
          directory: '/home/me/vaults/private',
        ),
      ),
      relays: const [
        SyncPeer(
          id: 'relay-id',
          url: 'wss://relay.internal.example.com/v1/sync/ws',
          state: SyncPeer.live,
          enabled: true,
          hasKey: true,
          durable: false,
        ),
      ],
    );
    for (final secret in [
      'Desk',
      'Phone',
      'Laptop',
      '妈妈',
      '访客',
      '482913',
      '/home',
      'internal',
      'example',
      '0123456789abcdef',
      'abcdefghijklmnop',
    ]) {
      expect(text, isNot(contains(secret)));
    }
    expect(text, contains('trouble=identity'));
    expect(text, contains('behind=>=3'));
    expect(text, contains('pairing step=confirm side=host'));
    expect(text, contains('relay1 scheme=wss key=true state=live'));
    expect(text, contains('durable=false'));
  });
}
