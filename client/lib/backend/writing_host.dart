import 'dart:convert';

/// 工作稿的传输：自动保存、恢复、放弃和正式保存一份还没写完的正文。
/// 命令与 `POST /v1/writings`、`bridge_writing` 同形，见 008 的工作稿接口。
///
/// 拒绝时抛 [WritingRefused]；对端没有这项能力（旧节点）时抛
/// [UnsupportedError]，绝不假装已经存好。
abstract interface class WritingHost {
  Future<Map<String, dynamic>> writing(Map<String, dynamic> command);
}

/// 一次正式保存的结果。重试同一次保存得到的是同一份。
class WritingReceipt {
  const WritingReceipt(this.entity, this.head);
  final String entity;

  /// 保存之后的头块，接着写时拿它当新的起点。
  final String head;
}

enum WritingReason { moved, settled, changed, deleted, heads, refused, context }

/// 宿主拒绝了自动保存或正式保存。已有的正文和工作稿都没有动。
class WritingRefused implements Exception {
  const WritingRefused(
    this.reason, {
    this.message = '',
    this.receipt,
    this.head,
  });

  final WritingReason reason;
  final String message;

  /// 其实已经保存过（只是没收到回复）时，当时的结果。
  final WritingReceipt? receipt;

  /// 正文在别处改过时，现在的头块。
  final String? head;

  /// 从统一的错误信封里认出拒绝；别的错误返回 null。
  static WritingRefused? parse(String raw) {
    try {
      final decoded = jsonDecode(raw);
      final error = decoded is Map ? decoded['error'] ?? decoded : null;
      if (error is! Map || error['code'] != 'writing_conflict') return null;
      final details = error['details'] as Map;
      final receipt = details['receipt'];
      return WritingRefused(
        WritingReason.values.byName(details['reason'] as String),
        message: '${error['message'] ?? ''}',
        head: details['head'] as String?,
        receipt: receipt is Map
            ? WritingReceipt(
                receipt['entity'] as String,
                receipt['head'] as String,
              )
            : null,
      );
    } catch (_) {
      return null;
    }
  }

  @override
  String toString() => message;
}
