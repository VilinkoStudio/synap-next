import 'dart:convert';

/// 设备直连和中继共用的错误：只有稳定代码，没有措辞。
///
/// 内核的代码原样带过来（见 `synap-pool` 的 `trouble.rs` 和 `synap-net` 的
/// `fault.rs`），下面几个是客户端自己会遇到的。怎么对人说只写在
/// `shell/sync/sync_words.dart`。
class SyncTrouble implements Exception {
  const SyncTrouble(this.code);

  /// 桥接抛出的错误形如 `{"error":{"code":…}}`，外面可能包着一层异常前缀。
  /// 认不出来的一律是 [unavailable]，原文可能带路径或凭据，不往上传。
  factory SyncTrouble.from(Object error) {
    if (error is SyncTrouble) return error;
    final text = '$error';
    final start = text.indexOf('{');
    if (start >= 0) {
      try {
        final code = switch (jsonDecode(text.substring(start))) {
          {'error': {'code': final String code}} => code,
          _ => null,
        };
        if (code != null && _shape.hasMatch(code)) return SyncTrouble(code);
      } on FormatException {
        // 不是错误信封。
      }
    }
    return const SyncTrouble(unavailable);
  }

  static final RegExp _shape = RegExp(r'^[a-z_]{1,32}$');

  /// 说不清的失败。
  static const String unavailable = 'unavailable';

  /// 内核的回答不是约定的形状。
  static const String badData = 'bad_data';

  /// 资料库已经关闭或切换。
  static const String closed = 'closed';

  // 中继设置。
  static const String addressEmpty = 'address_empty';
  static const String address = 'address';
  static const String addressScheme = 'address_scheme';
  static const String addressExtra = 'address_extra';
  static const String duplicate = 'duplicate';
  static const String missing = 'missing';
  static const String keystore = 'keystore';
  static const String preferences = 'preferences';
  static const String stopped = 'stopped';

  final String code;

  @override
  bool operator ==(Object other) => other is SyncTrouble && other.code == code;

  @override
  int get hashCode => code.hashCode;

  @override
  String toString() => 'SyncTrouble($code)';
}
