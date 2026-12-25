import '../../backend/sync_peers.dart';
import '../../backend/sync_pool.dart';
import '../../design/synap_tokens.dart';

/// 同步怎么对人说，只在这个文件里决定。
///
/// 输入是内核给的事实和代码，输出是句子、语气和下一步。这里不推断协议状态：
/// 在不在、确认到哪、出了什么事都是现成的字段。

/// 对某件事能做什么。`none` 是说清楚了但没有按钮可按。
enum SyncRemedy { none, retry, resume }

typedef TroubleWords = ({String what, String? next, SyncRemedy remedy});

const TroubleWords _unknown = (
  what: '同步暂时没有回应',
  next: '本机内容不受影响。稍后再试；一直这样就复制诊断信息反馈。',
  remedy: SyncRemedy.retry,
);

/// 设备直连和配对的代码，来自 `synap-pool` 的 `trouble.rs`。
TroubleWords troubleWords(String code) => switch (code) {
  // 两台设备之间
  'version' => (
    what: '两台设备的 Synap 版本不一样',
    next: '都更新到最新版，之后会自动接着同步。',
    remedy: SyncRemedy.none,
  ),
  'identity' => (
    what: '它没能证明自己属于这份资料库',
    next: '如果它重装过或用备份恢复过，请重新添加一次。',
    remedy: SyncRemedy.none,
  ),
  'content' => (
    what: '它发来的内容没有通过检查，这里没有收下',
    next: '本机内容不受影响。两台都更新后再试；仍然这样就复制诊断信息反馈。',
    remedy: SyncRemedy.retry,
  ),
  'refused' => (
    what: '它没有收下这里的内容',
    next: '到那台设备上打开同步设置，看看它那边的说明。',
    remedy: SyncRemedy.retry,
  ),
  'too_large' => (
    what: '两边相差太多，一次补不完',
    next: '在那台设备上重新加入一次，会直接拿到完整的一份。',
    remedy: SyncRemedy.none,
  ),
  'protocol' => (
    what: '两台设备没有对上话',
    next: '会自动重试。反复出现时，把两台都更新到最新版。',
    remedy: SyncRemedy.retry,
  ),
  // 本机
  'storage' => (
    what: '这台设备读写资料库失败',
    next: '检查磁盘空间，然后重新打开 Synap。',
    remedy: SyncRemedy.retry,
  ),
  'listen' => (
    what: '没能打开网络端口，别的设备找不到这里',
    next: '检查网络和防火墙设置，然后重试。',
    remedy: SyncRemedy.retry,
  ),
  'closed' => (
    what: '资料库已经关闭或切换',
    next: '重新打开同步设置就是当前这份。',
    remedy: SyncRemedy.none,
  ),
  'disabled' => (what: '这份资料库还没有别的设备', next: null, remedy: SyncRemedy.none),
  'paused' => (what: '设备同步已暂停', next: '继续同步之后再试。', remedy: SyncRemedy.resume),
  'not_ready' => (what: '网络还在启动', next: '过几秒再试一次。', remedy: SyncRemedy.retry),
  'name' => (
    what: '这个设备名称不能用',
    next: '不能为空，也不能太长或带特殊字符。',
    remedy: SyncRemedy.none,
  ),
  // 添加设备
  'invitation' => (
    what: '这份邀请不能用',
    next: '它可能不完整，或者已经用过。请在另一台设备上重新生成一份。',
    remedy: SyncRemedy.none,
  ),
  'expired' => (
    what: '邀请过期了',
    next: '每份邀请五分钟内有效。重新生成一份再来。',
    remedy: SyncRemedy.none,
  ),
  'unreachable' => (
    what: '联系不上那台设备',
    next: '确认两台在同一个网络里、Synap 都开着，然后再试一次。',
    remedy: SyncRemedy.none,
  ),
  'code' => (
    what: '数字没有对上，已经停下',
    next: '没有任何内容交给对方。重新生成一份邀请再来。',
    remedy: SyncRemedy.none,
  ),
  'cancelled' => (
    what: '这次添加已经取消',
    next: '需要的话重新开始就行。',
    remedy: SyncRemedy.none,
  ),
  'busy' => (what: '还有一次添加没有结束', next: '先完成或取消它。', remedy: SyncRemedy.none),
  'no_invite_right' => (
    what: '这台设备不能再介绍别的设备',
    next: '到最初的那台，或加入时被允许介绍别人的设备上操作。',
    remedy: SyncRemedy.none,
  ),
  'full' => (what: '这份资料库的设备数已经满了', next: null, remedy: SyncRemedy.none),
  'place' => (
    what: '没法在这个位置建立副本',
    next: '换一个还不存在的文件夹。',
    remedy: SyncRemedy.none,
  ),
  'copy' => (
    what: '副本没有传完整，已经清理掉',
    next: '当前资料库没有变化。重新生成一份邀请再来一次。',
    remedy: SyncRemedy.none,
  ),
  'handover' => (
    what: '已经批准它加入，但没等到它说副本装好了',
    next: '到那台设备上看看能不能打开。打不开就重新添加一次。',
    remedy: SyncRemedy.none,
  ),
  SyncTrouble.preferences => (
    what: '同步设置没能保存或读取',
    next: '检查磁盘空间后再试。',
    remedy: SyncRemedy.retry,
  ),
  _ => _unknown,
};

/// 中继的代码，来自 `synap-net` 的 `fault.rs`。同名的事在中继上说法不同。
TroubleWords relayTroubleWords(String code) => switch (code) {
  SyncTrouble.addressEmpty => (
    what: '请填写中继地址',
    next: null,
    remedy: SyncRemedy.none,
  ),
  SyncTrouble.address => (
    what: '这个地址写得不对',
    next: '例如 wss://relay.example.com',
    remedy: SyncRemedy.none,
  ),
  SyncTrouble.addressScheme => (
    what: '中继地址要以 wss:// 或 ws:// 开头',
    next: null,
    remedy: SyncRemedy.none,
  ),
  SyncTrouble.addressExtra => (
    what: '地址里不能带用户名、密码、参数或 # 片段',
    next: '密钥请填在下面单独的一栏。',
    remedy: SyncRemedy.none,
  ),
  SyncTrouble.duplicate => (
    what: '这个中继已经加过了',
    next: null,
    remedy: SyncRemedy.none,
  ),
  SyncTrouble.missing => (
    what: '这个中继已经被移除',
    next: null,
    remedy: SyncRemedy.none,
  ),
  SyncTrouble.keystore => (
    what: '系统密钥库没能存取这个密钥',
    next: '确认系统的密钥环已经解锁，再试一次。',
    remedy: SyncRemedy.retry,
  ),
  SyncTrouble.stopped => (
    what: '这个中继停止了',
    next: '重试就会重新连接。',
    remedy: SyncRemedy.retry,
  ),
  'unreachable' => (
    what: '现在连不上',
    next: '会自动再试。一直这样就检查地址和它是不是开着。',
    remedy: SyncRemedy.retry,
  ),
  'interrupted' => (what: '连接断了，会自动重连', next: null, remedy: SyncRemedy.retry),
  'tls' => (
    what: '它的证书没有通过验证',
    next: '检查地址是否正确；自己签发的证书不被接受。',
    remedy: SyncRemedy.retry,
  ),
  'unauthorized' => (
    what: '它不接受这个密钥',
    next: '编辑这个中继，重新填写密钥。',
    remedy: SyncRemedy.none,
  ),
  'not_a_relay' => (
    what: '这个地址上不是 Synap 中继',
    next: '检查地址和路径。',
    remedy: SyncRemedy.none,
  ),
  'relay_storage' => (
    what: '它自己的存储出了问题',
    next: '本机内容不受影响，等它恢复后会自动补上。',
    remedy: SyncRemedy.retry,
  ),
  'foreign' => (
    what: '里面放着另一份资料库的内容',
    next: '这里什么都没有收下，也没有往上写。请换一个中继。',
    remedy: SyncRemedy.none,
  ),
  'protocol' => (
    what: '它的回答不对，可能版本不同',
    next: '更新中继和客户端后再试。',
    remedy: SyncRemedy.retry,
  ),
  'too_large' => (what: '和它相差太多，一次补不完', next: null, remedy: SyncRemedy.none),
  _ => troubleWords(code),
};

/// 绝对时间，不写「几分钟前」：页面开着不动也不会变成假话。
String momentWords(DateTime at, {DateTime? now}) {
  final today = now ?? DateTime.now();
  String two(int value) => '$value'.padLeft(2, '0');
  final clock = '${two(at.hour)}:${two(at.minute)}';
  final days = DateTime(
    today.year,
    today.month,
    today.day,
  ).difference(DateTime(at.year, at.month, at.day)).inHours;
  // 按小时比较，夏令时那天的一天可能不是 24 小时。
  if (days.abs() < 12) return '今天 $clock';
  if (days > 0 && days < 36) return '昨天 $clock';
  final date = '${at.month} 月 ${at.day} 日';
  return at.year == today.year ? '$date $clock' : '${at.year} 年 $date';
}

String countWords(int count) {
  final digits = '$count';
  final out = StringBuffer();
  for (var i = 0; i < digits.length; i++) {
    if (i > 0 && (digits.length - i) % 3 == 0) out.write(',');
    out.write(digits[i]);
  }
  return out.toString();
}

/// 列表里的一行。[passing] 是说这句话可能马上过去，界面可以等一等再换。
typedef LineWords = ({
  String line,
  String? detail,
  SynapTone tone,
  bool passing,
});

LineWords _line(
  String line, {
  String? detail,
  SynapTone tone = SynapTone.neutral,
  bool passing = false,
}) => (line: line, detail: detail, tone: tone, passing: passing);

/// 一台设备现在怎样。不在线是平常的事，不用警示色。
LineWords deviceWords(PoolDevice device, {DateTime? now}) {
  if (device.trouble case final code?) {
    final words = troubleWords(code);
    return _line(words.what, detail: words.next, tone: SynapTone.warn);
  }
  final receipt = device.receipt;
  final level = receipt != null && receipt.behind == 0 && receipt.exact;
  switch (device.contact) {
    case PoolContact.granted:
      return _line(
        '已批准，等它第一次打开这份资料库',
        detail: '它连上来以后就会变成普通设备。如果那边已经放弃，可以从列表里拿掉。',
      );
    case PoolContact.present:
      return switch (device.exchange) {
        (stage: ExchangeStage.receiving, :final progress) => _line(
          '在线，正在收它的改动${_progress(progress)}',
          tone: SynapTone.accent,
          passing: true,
        ),
        (stage: ExchangeStage.sending, :final progress) => _line(
          '在线，正在把改动交给它${_progress(progress)}',
          tone: SynapTone.accent,
          passing: true,
        ),
        (stage: ExchangeStage.settled, progress: _) when level => _line(
          '在线，两边内容一致',
          tone: SynapTone.ok,
        ),
        _ => _line('在线，正在核对', tone: SynapTone.accent, passing: true),
      };
    case PoolContact.never || PoolContact.away || PoolContact.dialing:
      if (device.lastSeen == null) {
        return _line('还没和这台设备直接碰过面', detail: '它已经是这份资料库的设备。两台同时在线时会自动互相补齐。');
      }
      if (receipt == null) {
        return _line('离线', detail: '碰过面，但还没来得及核对完。下次在线会接着做。');
      }
      final at = momentWords(receipt.at, now: now);
      if (level) return _line('离线，这里的内容它都有了', detail: '$at 确认。');
      final count = countWords(receipt.behind);
      return _line(
        // 它也可能已经从中继或别的设备那里拿到，这里只能说没有凭据。
        '离线，有${receipt.exact ? '' : '至少'} $count 处改动还没确认它收到',
        detail: '$at 之前的内容它都有了。之后的改动已存在本机，它上线后自动补上。',
      );
  }
}

String _progress(Progress? progress) => progress == null
    ? ''
    : ' ${countWords(progress.done)} / ${countWords(progress.total)}';

/// 页面顶上那句话：需要我做什么吗。
typedef OverviewWords = ({
  String title,
  String body,
  SynapTone tone,
  SyncRemedy remedy,
});

OverviewWords overviewWords(PoolSnapshot pool, {DateTime? now}) {
  if (pool.trouble case final code?) {
    final words = troubleWords(code);
    return (
      title: words.what,
      body: words.next ?? '',
      tone: SynapTone.warn,
      remedy: words.remedy,
    );
  }
  if (pool.devices.isEmpty) {
    return (
      title: '这份资料库只在这台设备上',
      body: '再加一台，两边就各有完整的一份。离线也能写，碰面时自动补齐。',
      tone: SynapTone.neutral,
      remedy: SyncRemedy.none,
    );
  }
  if (pool.paused) {
    return (
      title: '设备同步已暂停',
      body: '两边都可以照常写，改动存在各自的设备上，继续之后自动补齐。',
      tone: SynapTone.neutral,
      remedy: SyncRemedy.resume,
    );
  }
  String names(Iterable<PoolDevice> devices) {
    final all = [for (final device in devices) _inText(_nameOf(device))];
    return all.length <= 2 ? all.join('和') : '${all.first}等 ${all.length} 台';
  }

  final members = pool.devices.where(
    (device) => device.contact != PoolContact.granted,
  );
  final stuck = members.where((device) => device.trouble != null);
  if (stuck.isNotEmpty) {
    return (
      title: '${names(stuck)}需要看一下'.trim(),
      body: '其他设备照常同步，本机内容不受影响。',
      tone: SynapTone.warn,
      remedy: SyncRemedy.none,
    );
  }
  final waiting = members.where(
    (device) => switch (device.receipt) {
      final receipt? => receipt.behind > 0 || !receipt.exact,
      null => true,
    },
  );
  if (members.isEmpty) {
    return (
      title: '等${names(pool.devices)}第一次打开资料库',
      body: '那边装好副本、连上来以后，两边就会自动保持一致。',
      tone: SynapTone.neutral,
      remedy: SyncRemedy.none,
    );
  }
  if (waiting.isEmpty) {
    final apart = members.any((d) => d.contact != PoolContact.present);
    return (
      title: '这里的内容，其他设备都有了',
      body: apart ? '它们离线时写的新内容，下次碰面会自动收进来。' : '新的改动会马上送过去，不需要做什么。',
      tone: SynapTone.ok,
      remedy: SyncRemedy.none,
    );
  }
  if (waiting.any((device) => device.contact == PoolContact.present)) {
    return (
      title: '正在和其他设备补齐',
      body: '可以继续写，不用等它。',
      tone: SynapTone.accent,
      remedy: SyncRemedy.none,
    );
  }
  return (
    title: '改动都存好了，等${names(waiting)}上线',
    body: '同时在线时会自动补齐，不需要做什么。',
    tone: SynapTone.neutral,
    remedy: SyncRemedy.none,
  );
}

String _nameOf(PoolDevice device) =>
    device.name.isEmpty ? '未命名设备' : device.name;

/// 名字放进中文句子里：西文字母和数字那一头留一个空格。
String _inText(String name) {
  bool western(int unit) => unit < 0x2E80;
  if (name.isEmpty) return name;
  return [
    if (western(name.codeUnits.first)) ' ',
    name,
    if (western(name.codeUnits.last)) ' ',
  ].join();
}

/// 走到哪一步了，两边各自怎么说。
({String title, String body}) pairingWords(PoolPairing pairing) {
  final peer = _inText(pairing.peerName.isEmpty ? '那台设备' : pairing.peerName);
  final host = pairing.outgoing;
  return switch (pairing.step) {
    PairingStep.inviting => (title: '等另一台设备使用邀请', body: '邀请用一次就作废，过期也会作废。'),
    PairingStep.joining => (title: '正在联系那台设备', body: '两台要在同一个网络里，Synap 都开着。'),
    PairingStep.confirm => (
      title: '两边是同一组数字吗',
      body: '请看一眼$peer的屏幕。数字一样，才说明连上的就是它。',
    ),
    PairingStep.waiting => (title: '等$peer也确认', body: '在那台设备上点一下「一样」。'),
    PairingStep.copying => (
      title: host ? '正在把资料库复制给$peer'.trim() : '正在复制资料库',
      body: '两台都别关。这台可以照常使用，新写的内容之后会自动补上。',
    ),
    PairingStep.installing => (
      title: host ? '$peer正在检查并装好副本'.trim() : '正在检查并装好副本',
      body: '全部收到了，核对无误后才会出现。',
    ),
    PairingStep.complete => (
      title: host ? '$peer也有这份资料库了'.trim() : '资料库准备好了',
      body: host ? '之后两边各自写，碰面时自动补齐。' : '这是一份新的副本，已经放进「工作区」。原来打开的资料库没有变化。',
    ),
    PairingStep.error => (
      title: troubleWords(pairing.trouble ?? '').what,
      body: troubleWords(pairing.trouble ?? '').next ?? '',
    ),
  };
}

/// 一个中继现在怎样。只说密文交没交到，不说别的设备读没读到。
LineWords relayWords(SyncPeer relay, {DateTime? now}) {
  final behind = switch (relay.behind) {
    final count? when count > 0 => '有 ${countWords(count)} 处改动还没交给它。',
    _ => null,
  };
  final aligned = switch (relay.alignedAt) {
    final at? => '${momentWords(at, now: now)} 核对过，它有这里的全部内容。',
    null => null,
  };
  switch (relay.state) {
    case SyncPeer.paused:
      return _line('已停用', detail: '不再和它交换，已经交给它的内容还在它那里。');
    case SyncPeer.live:
      return _line('已经交给它最新内容', detail: aligned, tone: SynapTone.ok);
    case SyncPeer.syncing:
      return _line('正在交换', tone: SynapTone.accent, passing: true);
    case SyncPeer.retrying || SyncPeer.error:
      final words = relayTroubleWords(relay.trouble ?? SyncTrouble.unavailable);
      final next = [?words.next, ?behind].join(' ');
      return _line(
        words.what,
        detail: next.isEmpty ? null : next,
        // 自己会好的不算问题；要人动手的才提醒。
        tone: words.remedy == SyncRemedy.retry && relay.trouble != 'tls'
            ? SynapTone.neutral
            : SynapTone.warn,
      );
    default:
      return _line('正在连接', passing: true);
  }
}
