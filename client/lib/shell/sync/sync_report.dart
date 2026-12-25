import '../../backend/sync_peers.dart';
import '../../backend/sync_pool.dart';

/// 可以直接贴给别人看的诊断。
///
/// 只有代码、计数、时间和缩短的标识：没有设备名、目录、中继地址、密钥、
/// 邀请或配对数字，也没有资料内容。
String syncReport({
  required PoolSnapshot? pool,
  required List<SyncPeer> relays,
  required String app,
  DateTime? now,
}) {
  final lines = <String>[
    'Synap 同步诊断',
    'app=$app at=${_time(now ?? DateTime.now())}',
  ];
  if (pool == null) {
    lines.add('direct=unavailable');
  } else {
    lines.add(
      'direct as_of=${_time(pool.asOf)} pool=${_short(pool.id)} '
      'self=${_short(pool.deviceId)} enabled=${pool.enabled} '
      'paused=${pool.paused} can_invite=${pool.canInvite} '
      'network=${pool.network.name} trouble=${pool.trouble ?? '-'}',
    );
    for (final (index, device) in pool.devices.indexed) {
      final exchange = device.exchange;
      final receipt = device.receipt;
      lines.add(
        'device${index + 1} id=${_short(device.id)} '
        'contact=${device.contact.name} seen=${_time(device.lastSeen)} '
        'retry=${_time(device.retryAt)} '
        'exchange=${exchange == null ? '-' : exchange.stage.name}'
        '${_progress(exchange?.progress)} '
        'receipt=${receipt == null ? '-' : _time(receipt.at)} '
        'behind=${receipt == null ? '-' : '${receipt.exact ? '' : '>='}${receipt.behind}'} '
        'trouble=${device.trouble ?? '-'}',
      );
    }
    if (pool.pairing case final pairing?) {
      lines.add(
        'pairing step=${pairing.step.name} '
        'side=${pairing.outgoing ? 'host' : 'guest'}'
        '${_progress(pairing.progress)} trouble=${pairing.trouble ?? '-'}',
      );
    }
  }
  for (final (index, relay) in relays.indexed) {
    lines.add(
      'relay${index + 1} scheme=${Uri.tryParse(relay.url)?.scheme ?? '-'} '
      'key=${relay.hasKey} state=${relay.state} '
      'durable=${relay.durable ?? 'unknown'} '
      'aligned=${_time(relay.alignedAt)} behind=${relay.behind ?? '-'} '
      'trouble=${relay.trouble ?? '-'}',
    );
  }
  return lines.join('\n');
}

String _time(DateTime? at) =>
    at == null ? '-' : '${at.toUtc().toIso8601String().split('.').first}Z';

String _short(String id) =>
    id.isEmpty ? '-' : id.substring(0, id.length < 8 ? id.length : 8);

String _progress(Progress? progress) =>
    progress == null ? '' : ' ${progress.done}/${progress.total}';
