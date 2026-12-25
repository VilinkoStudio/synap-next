import 'dart:async';
import 'dart:convert';
import 'dart:math' as math;

import 'package:flutter/foundation.dart';

import '../backend/record_actions.dart';
import '../backend/synap_backend.dart';
import '../backend/writing_host.dart';
import '../design/markdown/markdown_controller.dart';
import 'writing_store.dart';

part 'writing_shelf.dart';

/// 停下来多久存一次草稿，一直不停时最多隔多久。改自动保存的节奏只改这里。
const _pause = Duration(milliseconds: 600), _longest = Duration(seconds: 3);

/// 这份正文保存以后去哪里。草稿连同去处一起落盘，重开以后还认得。
sealed class WritingTarget {
  const WritingTarget();
  Map<String, dynamic> toJson();

  static WritingTarget? parse(Map<String, dynamic> json) => switch (json) {
    {
      'kind': 'edit',
      'entity': final String entity,
      'base': final String base,
    } =>
      BodyEdit(entity, base, title: json['title'] as String?),
    {'kind': 'new', 'place': final String place} => NewRecord(
      place: place,
      context: json['context'] as String?,
      into: json['into'] as String?,
      chosen: json['chosen'] == true,
      attributes: (json['attributes'] as Map? ?? const {}).cast(),
    ),
    _ => null,
  };
}

/// 新建一条，可以同时放进一个情景、带上来源或上一条的引用。
final class NewRecord extends WritingTarget {
  const NewRecord({
    required this.place,
    this.context,
    this.into,
    this.chosen = false,
    this.attributes = const {},
  });

  /// 从哪里开始写的，回到那里就接着写。
  final String place;
  final String? context;

  /// 情景的名字，只用来显示。
  final String? into;

  /// 情景是人特意选的，不再跟着所在的页面走。
  final bool chosen;
  final Map<String, dynamic> attributes;

  @override
  Map<String, dynamic> toJson() => {
    'kind': 'new',
    'place': place,
    'context': ?context,
    'into': ?into,
    if (chosen) 'chosen': true,
    if (attributes.isNotEmpty) 'attributes': attributes,
  };
}

/// 改已有记录的正文。[base] 是开始改时的头块，保存时宿主拿它核对。
final class BodyEdit extends WritingTarget {
  const BodyEdit(this.entity, this.base, {this.title});
  final String entity, base;
  final String? title;

  @override
  Map<String, dynamic> toJson() => {
    'kind': 'edit',
    'entity': entity,
    'base': base,
    'title': ?title,
  };
}

enum WritingState {
  /// 没写什么，或者和原文一样。
  blank,
  unsaved,
  kept,

  /// 草稿没存上，正在重试。文字还在。
  failed,
  publishing,

  /// 已正式保存，这份写作到此为止。
  published,
  discarded,
}

/// 一次写作：从第一个字到正式保存或放弃。
///
/// 底部短输入、展开的写作区、专注页都只是它的界面，拆掉重建不影响它。
/// 自动保存、提交、重试、恢复和拒绝以后的出路也都只在这里。
class Writing extends ChangeNotifier {
  Writing._(
    this._shelf,
    this._target, {
    String? original,
    StoredWriting? stored,
  }) : _original = original,
       _id = stored?.id ?? newWritingId(),
       _revision = stored?.revision ?? 0,
       touched = stored?.updated ?? DateTime.now() {
    final body = stored?.body ?? original;
    if (body != null) text.open(body);
    if (stored != null) _kept = _Page(stored.body, _target);
    _seen = text.text;
    text.addListener(_typed);
  }

  final WritingShelf _shelf;

  /// 文字、光标、选区和撤销记录。它跟着写作走，不属于哪个输入框。
  final text = MarkdownController();

  WritingTarget _target;
  WritingTarget get target => _target;
  DateTime touched;

  /// 改已有正文时原来的样子。从草稿恢复、原文又变过时不知道。
  String? _original;

  String _id;
  int _revision;
  String _seen = '';

  /// 已经落盘的那一页，和发出去还没收到回复的那一页。
  _Page? _kept, _inFlight;

  /// 按下保存时的正文。之后写的字不混进这一次。
  String? _sending;

  /// 上一次交出去的正文。没收到回复时，靠它认出那一次其实成了。
  String? _sent;
  WritingState? _ended;
  Object? _failure;
  WritingRefused? _refusal;

  /// 哪个窗口在哪一处写它。没人占着的才能被别处接上。
  WeakReference<Object>? _holder;
  String? _place;
  bool _untouched = true;

  /// 停下来就存的那一次，和一直不停时最晚的那一次。
  Timer? _timer, _deadline;
  int _failures = 0;
  Future<void>? _keeping;
  Future<WritingReceipt?>? _submitting;
  (WritingState, bool, Object?, WritingTarget)? _reported;

  bool _paused = false;

  /// 输入框里暂时不是正文：一条命令，或者给 AI 的追问。
  set paused(bool value) {
    if (_paused == value) return;
    _paused = value;
    _changed();
  }

  bool get isBlank => switch (_target) {
    NewRecord() => text.text.trim().isEmpty,
    BodyEdit() => text.text == _original,
  };
  bool get isEdit => _target is BodyEdit;

  /// 已经保存或放弃，不会再变。
  bool get isOver => _ended != null;
  bool get canSubmit => _ended == null && _sending == null && !isBlank;
  WritingHome get home => _shelf.home;

  WritingState get state {
    if (_ended case final ended?) return ended;
    if (_sending != null) return WritingState.publishing;
    if (_failure != null) return WritingState.failed;
    if (isBlank) return WritingState.blank;
    return _kept?.matches(text.text, _target) == true
        ? WritingState.kept
        : WritingState.unsaved;
  }

  /// 给人看的状态。草稿存好了和正式保存了是两回事，不共用一句话。
  String get status => switch (state) {
    WritingState.blank || WritingState.discarded => '',
    WritingState.unsaved =>
      home == WritingHome.unsupported ? '请升级节点，草稿未保存' : '尚未落盘',
    WritingState.kept => '草稿已保存',
    WritingState.failed => '草稿没存上，正在重试',
    WritingState.publishing => '正在保存…',
    WritingState.published => '已正式保存',
  };

  /// 上一次正式保存为什么没成。文字和草稿都还在。
  WritingRefused? get refusal => _refusal;
  Object? _error;
  String? get trouble => switch (_refusal?.reason) {
    null => _error == null ? null : '提交失败 · ${_reason(_error!)}',
    WritingReason.changed => '原文在别处改过了，没有覆盖。你写的还在这里。',
    WritingReason.deleted => '原来那条已经删除。你写的还在这里，可以另存为新记录。',
    WritingReason.heads => '原文有几个并存的版本，先在详情里理清再保存。你写的还在这里。',
    WritingReason.refused => '原来那条现在不能改正文。你写的还在这里，可以另存为新记录。',
    WritingReason.context => '「${_into ?? '所选情景'}」现在收不下这条，可以换一个地方保存。',
    WritingReason.moved || WritingReason.settled => '这份草稿在别处变过，请再保存一次。',
  };
  String? get _into => switch (_target) {
    NewRecord(:final into) => into,
    BodyEdit() => null,
  };

  /// 换一个去处，比如改记到另一个情景。
  void aim(WritingTarget target) {
    if (jsonEncode(target.toJson()) == jsonEncode(_target.toJson())) return;
    _target = target;
    if (target case NewRecord(chosen: true)) _untouched = false;
    if (_refusal?.reason == WritingReason.context) _refusal = null;
    _changed();
  }

  void _typed() {
    // 光标移动也会通知，那不算写了字。
    if (text.text == _seen) return;
    _seen = text.text;
    _untouched = false;
    touched = DateTime.now();
    _error = null;
    _changed();
  }

  void _changed() {
    _report();
    if (!_dirty) return;
    if (_sending != null || _failures > 0) return; // 收尾或重试时会再看一遍。
    _deadline ??= Timer(_longest, () => _keep().ignore());
    _schedule(_pause);
  }

  void _schedule(Duration after) {
    _timer?.cancel();
    _timer = Timer(after, () => _keep().ignore());
  }

  void _unschedule() {
    _timer?.cancel();
    _deadline?.cancel();
    _deadline = null;
  }

  void _report() {
    final now = (state, isBlank, _refusal ?? _error ?? home, _target);
    if (_reported == now) return;
    final blank = _reported?.$2;
    _reported = now;
    notifyListeners();
    if (blank != now.$2) _shelf._noticed();
  }

  String get _wanted => _sending ?? text.text;
  bool get _stored => _revision > 0 || _inFlight != null;
  bool get _dirty {
    if (_ended != null) return false;
    if (_sending == null) {
      if ((_paused && _inFlight == null) || home == WritingHome.unsupported) {
        return false;
      }
      if (isBlank) return _stored;
    }
    return _inFlight != null || _kept?.matches(_wanted, _target) != true;
  }

  /// 把现在的内容存成草稿，存好才返回。同一时刻只有一次在跑，后来的并进去。
  Future<void> _keep() {
    _unschedule();
    return _keeping ??= _keepAll().whenComplete(() => _keeping = null);
  }

  Future<void> _keepAll() async {
    try {
      while (_dirty) {
        final store = _shelf._store ?? (throw const _Offline());
        if (_sending == null && isBlank && _inFlight == null) {
          await _discardStored(store);
          continue;
        }
        // 上一页没收到回复，先原样再交一次才知道存到哪一版了。
        final page = _inFlight ??= _Page(_wanted, _target);
        try {
          _revision = await store.put(
            _id,
            _revision,
            page.body,
            page.target.toJson(),
          );
          _inFlight = null;
          _kept = page;
          _sent = null;
        } on WritingRefused catch (refused) {
          _inFlight = null;
          if (refused.reason != WritingReason.moved &&
              refused.reason != WritingReason.settled) {
            rethrow;
          }
          // 只有本窗口发过这一版的正式保存，回执才是在回答它。
          if ((refused.receipt, _sent) case (final receipt?, final sent?)) {
            _settle(receipt, sent);
          } else {
            // 另一个窗口接着写了这份，或者把它放弃了。文字不丢，另起一份。
            _restart();
          }
        }
      }
      _failure = null;
      _failures = 0;
      _report();
    } catch (error) {
      _failure = error;
      _failures++;
      _report();
      // 断开时等重新连上再说，见 [WritingShelf.connect]。
      if (error is! _Offline && _ended == null) {
        _schedule(Duration(seconds: math.min(30, 1 << math.min(_failures, 5))));
      }
      rethrow;
    }
  }

  Future<void> _discardStored(HostedWritings store) async {
    // 删除的答复也可能丢失。即使下一次输入和旧稿相同，也必须重新确认落盘。
    _kept = null;
    try {
      await store.discard(_id, _revision);
    } on WritingRefused catch (error) {
      // 别处已经改过：这里只丢弃本窗口的旧版本，不删对方的工作稿。
      if (error.reason != WritingReason.moved &&
          error.reason != WritingReason.settled) {
        rethrow;
      }
    }
    _restart();
  }

  void _restart() {
    _id = newWritingId();
    _revision = 0;
    _sent = null;
    _kept = _inFlight = null;
  }

  /// 正式保存一次，恰好写下此刻的正文。
  ///
  /// 连按几次得到同一次的结果。没成时返回 null，原因在 [trouble] 里，
  /// 文字和草稿都还在，再按一次就是重试，不会多出一条。
  /// [to] 在保存前重新核对去处；它抛的错当作没存成。
  Future<WritingReceipt?> submit({Future<WritingTarget> Function()? to}) =>
      _submitting ??= _submit(to).whenComplete(() => _submitting = null);

  Future<WritingReceipt?> _submit(Future<WritingTarget> Function()? to) async {
    if (_ended != null) return null;
    text.clearComposing();
    final body = text.text;
    if (home == WritingHome.unsupported) {
      _error = StateError(home.where);
      _report();
      return null;
    }
    if (isBlank) {
      // 一个字没改就不必写库，也就不会多出一版。
      if (_target case BodyEdit(:final entity, :final base)) {
        await discard();
        return WritingReceipt(entity, base);
      }
      return null;
    }
    _unschedule();
    _sending = body;
    _refusal = null;
    _error = null;
    _report();
    try {
      if (to != null) _target = await to();
      for (var again = false; ; again = true) {
        do {
          await _keep();
        } while (_dirty);
        if (_ended != null) return _receipt;
        final store = _shelf._store ?? (throw const _Offline());
        final write = await _write(body);
        _sent = body;
        try {
          final receipt = await store.publish(_id, _revision, write);
          _settle(receipt, body);
          return receipt;
        } on WritingRefused catch (refused) {
          _sent = null;
          final elsewhere =
              refused.reason == WritingReason.moved ||
              refused.reason == WritingReason.settled;
          if (!elsewhere || again) rethrow;
          _restart();
        }
      }
    } on WritingRefused catch (refused) {
      _refusal = refused;
      return null;
    } catch (error) {
      _error = error;
      return null;
    } finally {
      _sending = null;
      _changed();
    }
  }

  Future<WritingWrite> _write(String body) async {
    switch (_target) {
      case NewRecord(:final context, :final attributes):
        final format = await _shelf._format();
        return CreateRecord(
          format.schema,
          format.args(body, attributes: attributes),
          context,
        );
      case BodyEdit(:final entity, :final base):
        return ReplaceBody(entity, base);
    }
  }

  /// 最近一次正式保存的结果。
  WritingReceipt? get receipt => _receipt;
  WritingReceipt? _receipt;

  /// 正式保存成了。这期间没再写字就到此为止；又写了字就接着写同一条。
  void _settle(WritingReceipt receipt, String saved) {
    _receipt = receipt;
    if (text.text == saved) return _end(WritingState.published);
    final target = _target;
    _target = BodyEdit(
      receipt.entity,
      receipt.head,
      title: target is BodyEdit ? target.title : null,
    );
    _original = saved;
    _restart();
  }

  /// 用现在这份覆盖别处改过的原文。只在人看过冲突、明确选了以后调用。
  Future<WritingReceipt?> overwrite(String reviewedHead) async {
    if (_target case BodyEdit(:final entity, :final title)
        when _refusal?.reason == WritingReason.changed &&
            reviewedHead.isNotEmpty) {
      _original = null;
      return submit(
        to: () async => BodyEdit(entity, reviewedHead, title: title),
      );
    }
    return null;
  }

  /// 不动原来那条（或那个情景），把这份存进资料库，成为新的一条。
  Future<WritingReceipt?> saveAsNew() {
    _original = null;
    return submit(
      to: () async => switch (_target) {
        NewRecord(:final place, :final attributes) => NewRecord(
          place: place,
          chosen: true,
          attributes: attributes,
        ),
        BodyEdit() => const NewRecord(place: ''),
      },
    );
  }

  /// 对照和覆盖必须使用同一次读取的正文和版本，不能用报冲突时的旧版本。
  Future<({String body, String head})?> currentBody() async {
    final target = _target;
    if (target is! BodyEdit) return null;
    final backend = _shelf._backend ?? (throw const _Offline());
    final current = await backend.getEntity(target.entity);
    final body = bodyOf(current);
    final head = headOf(current);
    if (body == null ||
        head.isEmpty ||
        current['deleted'] == true ||
        current['heads'] != 1) {
      return null;
    }
    return (body: body, head: head);
  }

  Future<void> _flush() async {
    await _submitting;
    await _keeping;
    if (_dirty) await _keep();
  }

  bool get _needsFlush =>
      !isOver &&
      (_submitting != null ||
          _keeping != null ||
          _dirty ||
          (!_paused && !isBlank && state != WritingState.kept));

  /// 放弃。晚到的自动保存救不活它；没能放弃成功时抛错，内容还在。
  Future<void> discard() async {
    if (_sending != null) await _submitting;
    if (_ended != null) return;
    final discarded = text.text;
    _unschedule();
    final paused = _paused;
    _paused = true;
    try {
      await _keeping;
    } catch (_) {
      // 如果丢了自动保存的回复，先确认它实际存到了哪一版。
    }
    try {
      if (_ended != null) return;
      if (_stored) {
        final store = _shelf._store ?? (throw const _Offline());
        if (_inFlight != null) await _keep();
        if (_ended != null) return;
        await _discardStored(store);
      }
      if (text.text == discarded) _end(WritingState.discarded);
    } finally {
      _paused = paused;
      if (!isOver) _changed();
    }
  }

  /// 这段文字已经由别的入口用掉了，比如填进了表单或交给了 AI。
  /// 期间又写了新字就留着。
  Future<void> consumed(String used) async {
    if (text.text != used) return;
    try {
      await discard();
    } catch (error) {
      _error = StateError('已发送，但未能清理工作稿：${_reason(error)}');
      _report();
    }
  }

  void _end(WritingState state) {
    _ended = state;
    _unschedule();
    _shelf._remove(this);
    _report();
  }
}

/// 一页内容：正文和它的去处。
class _Page {
  _Page(this.body, this.target);
  final String body;
  final WritingTarget target;

  bool matches(String body, WritingTarget target) =>
      this.body == body &&
      (identical(this.target, target) ||
          jsonEncode(this.target.toJson()) == jsonEncode(target.toJson()));
}

class _Offline implements Exception {
  const _Offline();
  @override
  String toString() => '没有连接到它所在的资料库';
}

String newWritingId() {
  final random = math.Random.secure();
  // Web 的位移按 32 位计算，1 << 32 会得到 0。
  const wordRange = 0x100000000;
  return [
    for (var i = 0; i < 4; i++)
      random.nextInt(wordRange).toRadixString(16).padLeft(8, '0'),
  ].join();
}

String _reason(Object error) => error is StateError ? error.message : '$error';
