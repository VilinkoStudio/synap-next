import 'package:flutter/services.dart';

/// 一篇文字的撤销记录。它跟着文档走，不跟着输入框走：
/// 收起、展开、切换源码换的只是输入框，之前的每一步都还退得回去。
///
/// 只存每一步改动的那一小段。连着打的字合成一步，停顿、换行、移动光标或
/// 换一种操作就另起一步。输入法还在组词时不记，上屏后算一步。
class DocumentHistory {
  DocumentHistory(this._settled, {DateTime Function()? now})
    : _now = now ?? DateTime.now;

  static const _pause = Duration(milliseconds: 900);
  static const _limit = 500;

  final DateTime Function() _now;
  final _undo = <_Step>[], _redo = <_Step>[];

  /// 已经记下来的最新状态。组词期间它停在组词之前。
  TextEditingValue _settled;
  DateTime? _open;

  bool get canUndo => _undo.isNotEmpty;
  bool get canRedo => _redo.isNotEmpty;

  /// 换成另一篇文字，之前的步骤与它无关。
  void reset(TextEditingValue value) {
    _undo.clear();
    _redo.clear();
    _settled = value;
    _open = null;
  }

  void note(TextEditingValue value) {
    if (value.composing.isValid && !value.composing.isCollapsed) return;
    _settle(value);
  }

  /// 下一次改动另起一步。
  void seal() => _open = null;

  TextEditingValue? undo(TextEditingValue current) {
    _settle(current);
    return _move(_undo, _redo, back: true);
  }

  TextEditingValue? redo(TextEditingValue current) {
    _settle(current);
    return _move(_redo, _undo, back: false);
  }

  TextEditingValue? _move(
    List<_Step> from,
    List<_Step> to, {
    required bool back,
  }) {
    if (from.isEmpty) return null;
    final step = from.removeLast();
    to.add(step);
    _open = null;
    final (out, put) = back
        ? (step.inserted, step.removed)
        : (step.removed, step.inserted);
    return _settled = TextEditingValue(
      text: _settled.text.replaceRange(step.at, step.at + out.length, put),
      selection: back ? step.before : step.after,
    );
  }

  void _settle(TextEditingValue value) {
    final old = _settled.text, next = value.text;
    if (old == next) {
      if (value.selection != _settled.selection) _open = null;
      _settled = value;
      return;
    }
    final shorter = old.length < next.length ? old.length : next.length;
    var head = 0;
    while (head < shorter && old.codeUnitAt(head) == next.codeUnitAt(head)) {
      head++;
    }
    var tail = 0;
    while (tail < shorter - head &&
        old.codeUnitAt(old.length - 1 - tail) ==
            next.codeUnitAt(next.length - 1 - tail)) {
      tail++;
    }
    final step = _Step(
      at: head,
      removed: old.substring(head, old.length - tail),
      inserted: next.substring(head, next.length - tail),
      before: _settled.selection,
      after: value.selection,
    );
    final now = _now();
    final open = _open;
    _settled = value;
    _redo.clear();
    if (open != null &&
        now.difference(open) < _pause &&
        _undo.isNotEmpty &&
        _undo.last.absorb(step)) {
      _open = now;
      return;
    }
    _undo.add(step);
    if (_undo.length > _limit) _undo.removeAt(0);
    _open = step.inserted.contains('\n') ? null : now;
  }
}

class _Step {
  _Step({
    required this.at,
    required this.removed,
    required this.inserted,
    required this.before,
    required this.after,
  });

  int at;
  String removed, inserted;
  final TextSelection before;
  TextSelection after;

  bool absorb(_Step next) {
    if (next.inserted.contains('\n')) return false;
    if (removed.isEmpty &&
        next.removed.isEmpty &&
        next.at == at + inserted.length) {
      inserted += next.inserted;
    } else if (inserted.isEmpty &&
        next.inserted.isEmpty &&
        next.at + next.removed.length == at) {
      at = next.at;
      removed = next.removed + removed;
    } else {
      return false;
    }
    after = next.after;
    return true;
  }
}
