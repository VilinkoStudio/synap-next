import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../synap_tokens.dart';
import 'markdown_blocks.dart';
import 'markdown_inline_style.dart';
import 'markdown_view.dart';

/// Typora 风格的块级所见即所得 Markdown 编辑器（附一键「源码」切换）。
///
/// 核心体验：
/// - 底层始终是 100% 原始 Markdown 字符串（通过 [controller] 与外部双向同步）；
/// - 非聚焦块使用 [SynapMarkdownView] 真实渲染（表格、代码块、引用竖条、任务列表等）；
/// - 聚焦块原位展开为带实时行内样式的原生 `TextField`（守护中文 IME 组合态）；
/// - 可一键在「所见即所得」与单框「源码」模式之间无损切换；
/// - [expand] 为 `true` 时填满父容器高度并内部滚动（终端展开/全屏专注）；
///   为 `false` 时随内容自然增高（详情页原位编辑）。
class SynapMarkdownEditor extends StatefulWidget {
  const SynapMarkdownEditor({
    super.key,
    required this.controller,
    this.hintText = '开始书写，支持 Markdown…',
    this.autofocus = false,
    this.expand = false,
    this.minHeight = 160,
    this.showToolbar = true,
    this.initialSourceMode = false,
    this.onChanged,
    this.onSubmit,
    this.onCancel,
    this.trailingToolbarActions = const [],
  });

  final TextEditingController controller;
  final String hintText;
  final bool autofocus;
  final bool expand;
  final double minHeight;
  final bool showToolbar;
  final bool initialSourceMode;
  final ValueChanged<String>? onChanged;
  final VoidCallback? onSubmit;
  final VoidCallback? onCancel;

  /// 供宿主在工具栏右侧追加动作（例如「专注全屏」）。
  final List<Widget> trailingToolbarActions;

  @override
  State<SynapMarkdownEditor> createState() => _SynapMarkdownEditorState();
}

class _SynapMarkdownEditorState extends State<SynapMarkdownEditor> {
  int _nextId = 0;
  int _allocId() => ++_nextId;

  late List<MarkdownBlock> _blocks;
  final Map<int, MarkdownInlineEditingController> _blockCtrls = {};
  final Map<int, FocusNode> _blockFocus = {};

  late final MarkdownInlineEditingController _sourceCtrl;
  final FocusNode _sourceFocus = FocusNode();

  late bool _sourceMode = widget.initialSourceMode;
  int? _activeIndex;
  bool _syncingExternal = false;
  String _lastSyncedText = '';
  int? _pendingCursorOffset;
  int? _pendingFocusBlockId;

  @override
  void initState() {
    super.initState();
    _lastSyncedText = widget.controller.text;
    _blocks = splitMarkdownBlocks(_lastSyncedText, nextId: _allocId);
    _sourceCtrl = MarkdownInlineEditingController(text: _lastSyncedText);
    _sourceCtrl.addListener(_onSourceChanged);
    widget.controller.addListener(_onExternalChanged);
    if (widget.autofocus) {
      if (_sourceMode) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) _sourceFocus.requestFocus();
        });
      } else {
        _activeIndex = 0;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted && _blocks.isNotEmpty) {
            _focusBlock(0, offset: _blocks.first.text.length);
          }
        });
      }
    }
  }

  @override
  void didUpdateWidget(SynapMarkdownEditor oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      oldWidget.controller.removeListener(_onExternalChanged);
      widget.controller.addListener(_onExternalChanged);
      _applyExternalText(widget.controller.text);
    }
  }

  @override
  void dispose() {
    widget.controller.removeListener(_onExternalChanged);
    _sourceCtrl.removeListener(_onSourceChanged);
    _sourceCtrl.dispose();
    _sourceFocus.dispose();
    for (final c in _blockCtrls.values) {
      c.dispose();
    }
    for (final f in _blockFocus.values) {
      f.dispose();
    }
    super.dispose();
  }

  void _onExternalChanged() {
    if (_syncingExternal) return;
    final incoming = widget.controller.text;
    if (incoming == _lastSyncedText) return;
    _applyExternalText(incoming);
  }

  void _applyExternalText(String incoming) {
    setState(() {
      _lastSyncedText = incoming;
      _syncingExternal = true;
      if (_sourceCtrl.text != incoming) {
        _sourceCtrl.value = TextEditingValue(
          text: incoming,
          selection: TextSelection.collapsed(offset: incoming.length),
        );
      }
      _disposeUnusedBlockResources(const {});
      _blocks = splitMarkdownBlocks(incoming, nextId: _allocId);
      if (_activeIndex != null && _activeIndex! >= _blocks.length) {
        _activeIndex = _blocks.isEmpty ? null : _blocks.length - 1;
      }
      _syncingExternal = false;
    });
  }

  void _pushText(String next) {
    if (next == _lastSyncedText) return;
    _lastSyncedText = next;
    _syncingExternal = true;
    widget.controller.value = TextEditingValue(
      text: next,
      selection: TextSelection.collapsed(offset: next.length),
    );
    _syncingExternal = false;
    widget.onChanged?.call(next);
  }

  void _onSourceChanged() {
    if (_syncingExternal || !_sourceMode) return;
    _pushText(_sourceCtrl.text);
  }

  void _commitBlocks() {
    _pushText(joinMarkdownBlocks(_blocks));
  }

  MarkdownInlineEditingController _ctrlFor(MarkdownBlock block, SynapTokens t) {
    final existing = _blockCtrls[block.id];
    if (existing != null) {
      existing.tokens = t;
      return existing;
    }
    final ctrl = MarkdownInlineEditingController(text: block.text, tokens: t);
    ctrl.addListener(() => _onBlockTextChanged(block.id, ctrl));
    _blockCtrls[block.id] = ctrl;
    return ctrl;
  }

  FocusNode _focusFor(MarkdownBlock block) {
    return _blockFocus.putIfAbsent(block.id, () {
      final node = FocusNode(
        onKeyEvent: (_, event) => _handleBlockKey(block.id, event),
      );
      node.addListener(() {
        if (!node.hasFocus && !_sourceMode && mounted) {
          _onBlockBlur(block.id);
        }
      });
      return node;
    });
  }

  void _disposeUnusedBlockResources(Set<int> keepIds) {
    final staleCtrl = _blockCtrls.keys
        .where((id) => !keepIds.contains(id))
        .toList();
    for (final id in staleCtrl) {
      _blockCtrls.remove(id)?.dispose();
    }
    final staleFocus = _blockFocus.keys
        .where((id) => !keepIds.contains(id))
        .toList();
    for (final id in staleFocus) {
      _blockFocus.remove(id)?.dispose();
    }
  }

  void _onBlockTextChanged(int blockId, MarkdownInlineEditingController ctrl) {
    if (_syncingExternal || _sourceMode) return;
    final idx = _blocks.indexWhere((b) => b.id == blockId);
    if (idx == -1) return;
    final text = ctrl.text;
    if (_blocks[idx].text == text) return;
    _blocks[idx] = _blocks[idx].copyWith(
      text: text,
      kind: classifyMarkdownBlock(text),
    );
    _commitBlocks();
  }

  void _onBlockBlur(int blockId) {
    final idx = _blocks.indexWhere((b) => b.id == blockId);
    if (idx == -1) return;
    // 若用户在单块内粘贴了多段 Markdown，失焦时按块拆开以便后续渲染。
    final block = _blocks[idx];
    if (block.text.contains('\n\n') &&
        block.kind != MarkdownBlockKind.codeFence) {
      final sub = splitMarkdownBlocks(block.text, nextId: _allocId);
      if (sub.length > 1) {
        final last = sub.removeLast();
        sub.add(last.copyWith(after: block.after));
        setState(() {
          _blocks.replaceRange(idx, idx + 1, sub);
          _disposeUnusedBlockResources({for (final b in _blocks) b.id});
          if (_activeIndex == idx) _activeIndex = null;
        });
        _commitBlocks();
        return;
      }
    }
    if (_activeIndex == idx) {
      // 如果只是点击工具栏或切到另一块，新块会立即覆盖 `_activeIndex`。
      Future<void>.microtask(() {
        if (!mounted || _sourceMode) return;
        if (_activeIndex == idx) {
          final f = _blockFocus[blockId];
          if (f == null || !f.hasFocus) {
            setState(() => _activeIndex = null);
          }
        }
      });
    }
  }

  void _focusBlock(int index, {int? offset}) {
    if (index < 0 || index >= _blocks.length) return;
    final block = _blocks[index];
    final clamped = (offset ?? block.text.length).clamp(0, block.text.length);
    setState(() {
      _activeIndex = index;
      _pendingFocusBlockId = block.id;
      _pendingCursorOffset = clamped;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || _sourceMode) return;
      final id = _pendingFocusBlockId;
      if (id == null) return;
      final node = _blockFocus[id];
      final ctrl = _blockCtrls[id];
      if (node != null && ctrl != null) {
        final target = (_pendingCursorOffset ?? ctrl.text.length).clamp(
          0,
          ctrl.text.length,
        );
        ctrl.selection = TextSelection.collapsed(offset: target);
        node.requestFocus();
      }
      _pendingFocusBlockId = null;
      _pendingCursorOffset = null;
    });
  }

  void _toggleSourceMode() {
    setState(() {
      if (!_sourceMode) {
        final text = joinMarkdownBlocks(_blocks);
        _sourceMode = true;
        _activeIndex = null;
        _syncingExternal = true;
        _sourceCtrl.value = TextEditingValue(
          text: text,
          selection: TextSelection.collapsed(offset: text.length),
        );
        _syncingExternal = false;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) _sourceFocus.requestFocus();
        });
      } else {
        final text = _sourceCtrl.text;
        _sourceMode = false;
        _blocks = splitMarkdownBlocks(text, nextId: _allocId);
        _disposeUnusedBlockResources({for (final b in _blocks) b.id});
        _activeIndex = null;
      }
    });
  }

  void _toggleTaskInBlock(int blockIndex, int taskIndex) {
    final block = _blocks[blockIndex];
    final updated = toggleMarkdownTaskAt(block.text, taskIndex);
    if (updated == block.text) return;
    setState(() {
      _blocks[blockIndex] = block.copyWith(text: updated);
      final ctrl = _blockCtrls[block.id];
      if (ctrl != null) {
        _syncingExternal = true;
        ctrl.text = updated;
        _syncingExternal = false;
      }
    });
    _commitBlocks();
  }

  KeyEventResult _handleGlobalShortcut(KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final hw = HardwareKeyboard.instance;
    final meta = hw.isControlPressed || hw.isMetaPressed;
    final key = event.logicalKey;

    if (key == LogicalKeyboardKey.escape && widget.onCancel != null) {
      widget.onCancel!();
      return KeyEventResult.handled;
    }
    if (meta &&
        (key == LogicalKeyboardKey.enter ||
            key == LogicalKeyboardKey.numpadEnter) &&
        widget.onSubmit != null) {
      widget.onSubmit!();
      return KeyEventResult.handled;
    }
    if (meta && !hw.isAltPressed && !hw.isShiftPressed) {
      if (key == LogicalKeyboardKey.keyB) {
        _wrapSelection('**', '**');
        return KeyEventResult.handled;
      }
      if (key == LogicalKeyboardKey.keyI) {
        _wrapSelection('*', '*');
        return KeyEventResult.handled;
      }
      if (key == LogicalKeyboardKey.keyE) {
        _wrapSelection('`', '`');
        return KeyEventResult.handled;
      }
      if (key == LogicalKeyboardKey.keyK) {
        _insertLink();
        return KeyEventResult.handled;
      }
    }
    return KeyEventResult.ignored;
  }

  KeyEventResult _handleBlockKey(int blockId, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    final shortcut = _handleGlobalShortcut(event);
    if (shortcut == KeyEventResult.handled) return shortcut;

    final idx = _blocks.indexWhere((b) => b.id == blockId);
    if (idx == -1) return KeyEventResult.ignored;
    final ctrl = _blockCtrls[blockId];
    if (ctrl == null) return KeyEventResult.ignored;
    // 严格保护中文/日文输入法组合态：组合中不劫持任何按键。
    if (ctrl.value.composing.isValid) return KeyEventResult.ignored;

    final key = event.logicalKey;
    final hw = HardwareKeyboard.instance;
    final hasMeta = hw.isControlPressed || hw.isMetaPressed || hw.isAltPressed;
    if (hasMeta) return KeyEventResult.ignored;

    final sel = ctrl.selection;
    final text = ctrl.text;
    final block = _blocks[idx];

    // 上/下方向键在首末行无缝跨块移动。
    if (key == LogicalKeyboardKey.arrowUp && sel.isCollapsed && idx > 0) {
      if (!text.substring(0, sel.start).contains('\n')) {
        _focusBlock(idx - 1, offset: _blocks[idx - 1].text.length);
        return KeyEventResult.handled;
      }
    }
    if (key == LogicalKeyboardKey.arrowDown &&
        sel.isCollapsed &&
        idx < _blocks.length - 1) {
      if (!text.substring(sel.end).contains('\n')) {
        _focusBlock(idx + 1, offset: 0);
        return KeyEventResult.handled;
      }
    }

    // Backspace 在块首时合并上一块。
    if (key == LogicalKeyboardKey.backspace &&
        sel.isCollapsed &&
        sel.start == 0 &&
        idx > 0) {
      _mergeWithPrevious(idx);
      return KeyEventResult.handled;
    }

    final isEnter =
        key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter;
    if (!isEnter || event is KeyRepeatEvent) return KeyEventResult.ignored;

    // Shift+Enter：永远在块内插软换行。
    if (hw.isShiftPressed) {
      _replaceInCtrl(ctrl, sel.start, sel.end, '\n');
      return KeyEventResult.handled;
    }

    // 代码块 / 表格内部：普通 Enter 也是换行。
    if (block.kind == MarkdownBlockKind.codeFence ||
        block.kind == MarkdownBlockKind.table) {
      _replaceInCtrl(ctrl, sel.start, sel.end, '\n');
      return KeyEventResult.handled;
    }

    // 列表块：自动续项；空列表项按 Enter 退出为新段落。
    if (block.kind == MarkdownBlockKind.list && sel.isCollapsed) {
      final lineStart = text.lastIndexOf('\n', sel.start > 0 ? sel.start - 1 : 0) + 1;
      final curLineStart = sel.start == 0 ? 0 : lineStart;
      final lineEnd = text.indexOf('\n', sel.start);
      final curLine = text.substring(
        curLineStart,
        lineEnd == -1 ? text.length : lineEnd,
      );
      final taskEmpty = RegExp(r'^(\s*)(?:[-*+]|\d+[.)])\s+\[[ xX]\]\s*$').firstMatch(curLine);
      final bulletEmpty = RegExp(r'^(\s*)(?:[-*+]|\d+[.)])\s*$').firstMatch(curLine);
      if (taskEmpty != null || bulletEmpty != null) {
        final before = text.substring(0, curLineStart).replaceFirst(RegExp(r'\n$'), '');
        final after = lineEnd == -1 ? '' : text.substring(lineEnd + 1);
        _exitBlockToParagraph(idx, before, after);
        return KeyEventResult.handled;
      }
      final taskMatch = RegExp(r'^(\s*)([-*+])\s+\[[ xX]\]\s+').firstMatch(curLine);
      if (taskMatch != null) {
        _replaceInCtrl(ctrl, sel.start, sel.end, '\n${taskMatch.group(1)}${taskMatch.group(2)} [ ] ');
        return KeyEventResult.handled;
      }
      final olMatch = RegExp(r'^(\s*)(\d+)([.)])\s+').firstMatch(curLine);
      if (olMatch != null) {
        final nextNum = (int.tryParse(olMatch.group(2)!) ?? 0) + 1;
        _replaceInCtrl(ctrl, sel.start, sel.end, '\n${olMatch.group(1)}$nextNum${olMatch.group(3)} ');
        return KeyEventResult.handled;
      }
      final ulMatch = RegExp(r'^(\s*)([-*+])\s+').firstMatch(curLine);
      if (ulMatch != null) {
        _replaceInCtrl(ctrl, sel.start, sel.end, '\n${ulMatch.group(1)}${ulMatch.group(2)} ');
        return KeyEventResult.handled;
      }
    }

    // 引用块：自动续 `> `；空引用行按 Enter 退出为新段落。
    if (block.kind == MarkdownBlockKind.blockquote && sel.isCollapsed) {
      final lineStart = text.lastIndexOf('\n', sel.start > 0 ? sel.start - 1 : 0) + 1;
      final curLineStart = sel.start == 0 ? 0 : lineStart;
      final lineEnd = text.indexOf('\n', sel.start);
      final curLine = text.substring(
        curLineStart,
        lineEnd == -1 ? text.length : lineEnd,
      );
      if (RegExp(r'^ {0,3}>\s*$').hasMatch(curLine)) {
        final before = text.substring(0, curLineStart).replaceFirst(RegExp(r'\n$'), '');
        final after = lineEnd == -1 ? '' : text.substring(lineEnd + 1);
        _exitBlockToParagraph(idx, before, after);
        return KeyEventResult.handled;
      }
      _replaceInCtrl(ctrl, sel.start, sel.end, '\n> ');
      return KeyEventResult.handled;
    }

    // 段落 / 标题 / 分割线：Enter 拆成新段落块。
    final before = text.substring(0, sel.start);
    final after = text.substring(sel.end);
    _splitBlock(idx, before, after);
    return KeyEventResult.handled;
  }

  void _splitBlock(int idx, String before, String after) {
    final cur = _blocks[idx];
    final nextBlock = MarkdownBlock(
      id: _allocId(),
      kind: classifyMarkdownBlock(after),
      text: after,
      after: cur.after,
    );
    final updatedCur = cur.copyWith(
      text: before,
      kind: classifyMarkdownBlock(before),
      after: '\n\n',
    );
    setState(() {
      _blocks[idx] = updatedCur;
      _blocks.insert(idx + 1, nextBlock);
      final ctrl = _blockCtrls[cur.id];
      if (ctrl != null) {
        _syncingExternal = true;
        ctrl.text = before;
        _syncingExternal = false;
      }
    });
    _commitBlocks();
    _focusBlock(idx + 1, offset: 0);
  }

  void _exitBlockToParagraph(int idx, String before, String after) {
    final cur = _blocks[idx];
    final newPara = MarkdownBlock(
      id: _allocId(),
      kind: MarkdownBlockKind.paragraph,
      text: after,
      after: cur.after,
    );
    setState(() {
      if (before.isEmpty) {
        _blocks[idx] = newPara;
        _disposeUnusedBlockResources({for (final b in _blocks) b.id});
      } else {
        _blocks[idx] = cur.copyWith(
          text: before,
          kind: classifyMarkdownBlock(before),
          after: '\n\n',
        );
        _blocks.insert(idx + 1, newPara);
        final ctrl = _blockCtrls[cur.id];
        if (ctrl != null) {
          _syncingExternal = true;
          ctrl.text = before;
          _syncingExternal = false;
        }
      }
    });
    _commitBlocks();
    _focusBlock(before.isEmpty ? idx : idx + 1, offset: 0);
  }

  void _mergeWithPrevious(int idx) {
    final prev = _blocks[idx - 1];
    final cur = _blocks[idx];
    if (cur.text.isEmpty && _blocks.length > 1) {
      final keepAfter = cur.after;
      setState(() {
        _blocks[idx - 1] = prev.copyWith(after: keepAfter);
        _blocks.removeAt(idx);
        _disposeUnusedBlockResources({for (final b in _blocks) b.id});
      });
      _commitBlocks();
      _focusBlock(idx - 1, offset: prev.text.length);
      return;
    }
    if (prev.kind == MarkdownBlockKind.codeFence ||
        prev.kind == MarkdownBlockKind.thematicBreak ||
        prev.kind == MarkdownBlockKind.table) {
      _focusBlock(idx - 1, offset: prev.text.length);
      return;
    }
    final joinOffset = prev.text.length;
    final merged = '${prev.text}${cur.text}';
    setState(() {
      _blocks[idx - 1] = prev.copyWith(
        text: merged,
        kind: classifyMarkdownBlock(merged),
        after: cur.after,
      );
      _blocks.removeAt(idx);
      final prevCtrl = _blockCtrls[prev.id];
      if (prevCtrl != null) {
        _syncingExternal = true;
        prevCtrl.text = merged;
        _syncingExternal = false;
      }
      _disposeUnusedBlockResources({for (final b in _blocks) b.id});
    });
    _commitBlocks();
    _focusBlock(idx - 1, offset: joinOffset);
  }

  void _replaceInCtrl(
    TextEditingController ctrl,
    int start,
    int end,
    String insertion, {
    int? cursorOffset,
  }) {
    final safeStart = start.clamp(0, ctrl.text.length);
    final safeEnd = end.clamp(safeStart, ctrl.text.length);
    final nextText = ctrl.text.replaceRange(safeStart, safeEnd, insertion);
    final nextCursor = cursorOffset ?? (safeStart + insertion.length);
    ctrl.value = TextEditingValue(
      text: nextText,
      selection: TextSelection.collapsed(
        offset: nextCursor.clamp(0, nextText.length),
      ),
    );
  }

  TextEditingController? _activeController() {
    if (_sourceMode) return _sourceCtrl;
    final idx = _activeIndex;
    if (idx == null || idx < 0 || idx >= _blocks.length) return null;
    return _blockCtrls[_blocks[idx].id];
  }

  void _wrapSelection(String prefix, String suffix) {
    var ctrl = _activeController();
    if (ctrl == null && !_sourceMode && _blocks.isNotEmpty) {
      _focusBlock(_blocks.length - 1);
      return;
    }
    if (ctrl == null) return;
    final sel = ctrl.selection;
    final start = sel.isValid ? sel.start : ctrl.text.length;
    final end = sel.isValid ? sel.end : start;
    final selected = ctrl.text.substring(start, end);
    if (selected.isEmpty) {
      _replaceInCtrl(
        ctrl,
        start,
        end,
        '$prefix$suffix',
        cursorOffset: start + prefix.length,
      );
    } else {
      _replaceInCtrl(
        ctrl,
        start,
        end,
        '$prefix$selected$suffix',
        cursorOffset: start + prefix.length + selected.length + suffix.length,
      );
    }
  }

  void _insertLink() {
    final ctrl = _activeController();
    if (ctrl == null) return;
    final sel = ctrl.selection;
    final start = sel.isValid ? sel.start : ctrl.text.length;
    final end = sel.isValid ? sel.end : start;
    final selected = ctrl.text.substring(start, end);
    if (selected.isEmpty) {
      _replaceInCtrl(ctrl, start, end, '[文字](https://)', cursorOffset: start + 1);
    } else {
      _replaceInCtrl(
        ctrl,
        start,
        end,
        '[$selected](https://)',
        cursorOffset: start + selected.length + 10,
      );
    }
  }

  void _toggleLinePrefix(String prefix) {
    final ctrl = _activeController();
    if (ctrl == null) return;
    final sel = ctrl.selection;
    final pos = sel.isValid ? sel.start : 0;
    final text = ctrl.text;
    final lineStart = pos == 0 ? 0 : text.lastIndexOf('\n', pos - 1) + 1;
    final lineEnd = text.indexOf('\n', pos);
    final line = text.substring(lineStart, lineEnd == -1 ? text.length : lineEnd);
    if (line.startsWith(prefix)) {
      _replaceInCtrl(
        ctrl,
        lineStart,
        lineStart + prefix.length,
        '',
        cursorOffset: (pos - prefix.length).clamp(lineStart, text.length),
      );
    } else {
      _replaceInCtrl(
        ctrl,
        lineStart,
        lineStart,
        prefix,
        cursorOffset: pos + prefix.length,
      );
    }
  }

  void _cycleHeading() {
    final ctrl = _activeController();
    if (ctrl == null) return;
    final sel = ctrl.selection;
    final pos = sel.isValid ? sel.start : 0;
    final text = ctrl.text;
    final lineStart = pos == 0 ? 0 : text.lastIndexOf('\n', pos - 1) + 1;
    final lineEnd = text.indexOf('\n', pos);
    final line = text.substring(lineStart, lineEnd == -1 ? text.length : lineEnd);
    final match = RegExp(r'^(#{1,3})\s+').firstMatch(line);
    if (match == null) {
      _replaceInCtrl(ctrl, lineStart, lineStart, '## ', cursorOffset: pos + 3);
    } else {
      final level = match.group(1)!.length;
      final next = level >= 3 ? '' : '${'#' * (level + 1)} ';
      _replaceInCtrl(
        ctrl,
        lineStart,
        lineStart + match.end,
        next,
        cursorOffset: (pos + next.length - match.end).clamp(lineStart, text.length + next.length),
      );
    }
  }

  void _insertCodeFence() {
    if (_sourceMode) {
      _wrapSelection('\n```\n', '\n```\n');
      return;
    }
    final insertAt = (_activeIndex ?? (_blocks.length - 1)) + 1;
    final newBlock = MarkdownBlock(
      id: _allocId(),
      kind: MarkdownBlockKind.codeFence,
      text: '```\n\n```',
      after: '\n\n',
    );
    setState(() {
      if (_blocks.isNotEmpty && _blocks[insertAt - 1].text.isEmpty) {
        _blocks[insertAt - 1] = newBlock.copyWith(
          after: _blocks[insertAt - 1].after,
        );
        _disposeUnusedBlockResources({for (final b in _blocks) b.id});
      } else {
        if (insertAt - 1 >= 0 && !_blocks[insertAt - 1].after.contains('\n\n')) {
          _blocks[insertAt - 1] = _blocks[insertAt - 1].copyWith(after: '\n\n');
        }
        _blocks.insert(insertAt, newBlock);
      }
    });
    _commitBlocks();
    final focusIdx = _blocks.indexWhere((b) => b.id == newBlock.id);
    if (focusIdx != -1) _focusBlock(focusIdx, offset: 4);
  }

  void _insertDivider() {
    if (_sourceMode) {
      final sel = _sourceCtrl.selection;
      final pos = sel.isValid ? sel.start : _sourceCtrl.text.length;
      _replaceInCtrl(_sourceCtrl, pos, pos, '\n\n---\n\n');
      return;
    }
    final insertAt = (_activeIndex ?? (_blocks.length - 1)) + 1;
    final hr = MarkdownBlock(
      id: _allocId(),
      kind: MarkdownBlockKind.thematicBreak,
      text: '---',
      after: '\n\n',
    );
    final trailing = MarkdownBlock(
      id: _allocId(),
      kind: MarkdownBlockKind.paragraph,
      text: '',
    );
    setState(() {
      if (insertAt - 1 >= 0 && !_blocks[insertAt - 1].after.contains('\n\n')) {
        _blocks[insertAt - 1] = _blocks[insertAt - 1].copyWith(after: '\n\n');
      }
      _blocks.insert(insertAt, hr);
      _blocks.insert(insertAt + 1, trailing);
    });
    _commitBlocks();
    _focusBlock(insertAt + 1, offset: 0);
  }

  void _focusTrailingArea() {
    if (_blocks.isEmpty) {
      setState(() {
        _blocks.add(
          MarkdownBlock(
            id: _allocId(),
            kind: MarkdownBlockKind.paragraph,
            text: '',
          ),
        );
      });
      _focusBlock(0, offset: 0);
      return;
    }
    final last = _blocks.last;
    if (last.kind == MarkdownBlockKind.paragraph && last.text.isEmpty) {
      _focusBlock(_blocks.length - 1, offset: 0);
    } else if (last.kind == MarkdownBlockKind.paragraph) {
      _focusBlock(_blocks.length - 1, offset: last.text.length);
    } else {
      setState(() {
        _blocks[_blocks.length - 1] = last.copyWith(
          after: last.after.isEmpty ? '\n\n' : last.after,
        );
        _blocks.add(
          MarkdownBlock(
            id: _allocId(),
            kind: MarkdownBlockKind.paragraph,
            text: '',
          ),
        );
      });
      _commitBlocks();
      _focusBlock(_blocks.length - 1, offset: 0);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    _sourceCtrl.tokens = t;

    final body = _sourceMode ? _buildSourceEditor(t) : _buildBlockEditor(t);

    return Container(
      decoration: BoxDecoration(
        color: t.surfaceBg,
        borderRadius: BorderRadius.circular(t.controlRadius + 2),
        border: Border.all(color: t.borderStrong, width: t.borderWidth),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: widget.expand ? MainAxisSize.max : MainAxisSize.min,
        children: [
          if (widget.showToolbar) _buildToolbar(t),
          if (widget.expand)
            Expanded(child: body)
          else
            ConstrainedBox(
              constraints: BoxConstraints(minHeight: widget.minHeight),
              child: body,
            ),
        ],
      ),
    );
  }

  Widget _buildToolbar(SynapTokens t) {
    Widget tool(IconData icon, String tooltip, VoidCallback onPressed) =>
        Tooltip(
          message: tooltip,
          child: InkWell(
            borderRadius: BorderRadius.circular(5),
            onTap: onPressed,
            child: Padding(
              padding: const EdgeInsets.all(6),
              child: Icon(icon, size: 16, color: t.textSecondary),
            ),
          ),
        );

    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 5),
      decoration: BoxDecoration(
        color: t.surfaceSubtleBg.withValues(alpha: 0.6),
        border: Border(
          bottom: BorderSide(color: t.border, width: t.borderWidth),
        ),
        borderRadius: BorderRadius.vertical(
          top: Radius.circular(t.controlRadius + 1),
        ),
      ),
      child: Row(
        children: [
          Expanded(
            child: SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: Row(
                children: [
                  tool(Icons.title_rounded, '切换标题级别', _cycleHeading),
                  tool(Icons.format_bold_rounded, '粗体 (Ctrl+B)', () => _wrapSelection('**', '**')),
                  tool(Icons.format_italic_rounded, '斜体 (Ctrl+I)', () => _wrapSelection('*', '*')),
                  tool(Icons.strikethrough_s_rounded, '删除线', () => _wrapSelection('~~', '~~')),
                  tool(Icons.code_rounded, '行内代码 (Ctrl+E)', () => _wrapSelection('`', '`')),
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 4),
                    child: Container(width: 1, height: 14, color: t.border),
                  ),
                  tool(Icons.format_list_bulleted_rounded, '无序列表', () => _toggleLinePrefix('- ')),
                  tool(Icons.check_box_outlined, '任务列表', () => _toggleLinePrefix('- [ ] ')),
                  tool(Icons.format_quote_rounded, '引用', () => _toggleLinePrefix('> ')),
                  tool(Icons.data_object_rounded, '代码块', _insertCodeFence),
                  tool(Icons.link_rounded, '链接 (Ctrl+K)', _insertLink),
                  tool(Icons.horizontal_rule_rounded, '分割线', _insertDivider),
                ],
              ),
            ),
          ),
          const SizedBox(width: 6),
          ...widget.trailingToolbarActions,
          InkWell(
            borderRadius: BorderRadius.circular(5),
            onTap: _toggleSourceMode,
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              decoration: BoxDecoration(
                color: _sourceMode ? t.accentSoft : Colors.transparent,
                borderRadius: BorderRadius.circular(5),
                border: Border.all(
                  color: _sourceMode ? t.accent : t.border,
                  width: 0.75,
                ),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(
                    _sourceMode ? Icons.visibility_outlined : Icons.code_rounded,
                    size: 13,
                    color: _sourceMode ? t.accent : t.textSecondary,
                  ),
                  const SizedBox(width: 4),
                  Text(
                    _sourceMode ? '预览' : '源码',
                    style: t.textStyle(SynapTextRole.caption).copyWith(
                      color: _sourceMode ? t.accent : t.textSecondary,
                      fontWeight: FontWeight.w500,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildSourceEditor(SynapTokens t) {
    final field = Focus(
      canRequestFocus: false,
      onKeyEvent: (_, event) => _handleGlobalShortcut(event),
      child: TextField(
        controller: _sourceCtrl,
        focusNode: _sourceFocus,
        maxLines: null,
        expands: widget.expand,
        textAlignVertical: TextAlignVertical.top,
        keyboardType: TextInputType.multiline,
        style: t.textStyle(SynapTextRole.body).copyWith(height: 1.7),
        decoration: InputDecoration(
          hintText: widget.hintText,
          hintStyle: t.textStyle(SynapTextRole.body).copyWith(color: t.textMuted),
          border: InputBorder.none,
          enabledBorder: InputBorder.none,
          focusedBorder: InputBorder.none,
          filled: false,
          isDense: true,
          contentPadding: const EdgeInsets.all(16),
        ),
      ),
    );
    if (widget.expand) return field;
    return field;
  }

  Widget _buildBlockEditor(SynapTokens t) {
    final items = <Widget>[
      for (var i = 0; i < _blocks.length; i++) _buildBlockItem(i, t),
    ];

    final column = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: [
        ...items,
        // 点击正文末尾空白区继续输入，贴近 Typora 的整页书写手感。
        GestureDetector(
          behavior: HitTestBehavior.translucent,
          onTap: _focusTrailingArea,
          child: SizedBox(height: widget.expand ? 120 : 32),
        ),
      ],
    );

    final padded = Padding(
      padding: const EdgeInsets.fromLTRB(16, 12, 16, 8),
      child: column,
    );

    if (widget.expand) {
      return SingleChildScrollView(
        child: padded,
      );
    }
    return padded;
  }

  Widget _buildBlockItem(int index, SynapTokens t) {
    final block = _blocks[index];
    final isActive = _activeIndex == index;
    final showEmptyHint =
        _blocks.length == 1 && block.text.isEmpty && widget.hintText.isNotEmpty;

    if (isActive) {
      final ctrl = _ctrlFor(block, t);
      final focus = _focusFor(block);
      final isCode = block.kind == MarkdownBlockKind.codeFence;
      return Container(
        key: ValueKey('md-block-edit-${block.id}'),
        margin: const EdgeInsets.symmetric(vertical: 2),
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 3),
        decoration: BoxDecoration(
          color: isCode
              ? t.surfaceSubtleBg
              : t.accent.withValues(alpha: 0.06),
          borderRadius: BorderRadius.circular(5),
          border: Border(
            left: BorderSide(
              color: t.accent.withValues(alpha: 0.55),
              width: 2,
            ),
          ),
        ),
        child: TextField(
          controller: ctrl,
          focusNode: focus,
          maxLines: null,
          keyboardType: TextInputType.multiline,
          style: t
              .textStyle(isCode ? SynapTextRole.code : SynapTextRole.body)
              .copyWith(height: isCode ? 1.55 : 1.7),
          decoration: InputDecoration(
            hintText: showEmptyHint ? widget.hintText : null,
            hintStyle: t.textStyle(SynapTextRole.body).copyWith(color: t.textMuted),
            border: InputBorder.none,
            enabledBorder: InputBorder.none,
            focusedBorder: InputBorder.none,
            filled: false,
            isDense: true,
            contentPadding: const EdgeInsets.symmetric(vertical: 2),
          ),
        ),
      );
    }

    // 非聚焦块：真实 Markdown 渲染；点击原位展开为编辑态。
    final emptyPlaceholder = block.text.trim().isEmpty;
    return MouseRegion(
      key: ValueKey('md-block-view-${block.id}'),
      cursor: SystemMouseCursors.text,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () => _focusBlock(index, offset: block.text.length),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 5),
          child: emptyPlaceholder
              ? Text(
                  showEmptyHint ? widget.hintText : ' ',
                  style: t
                      .textStyle(SynapTextRole.body)
                      .copyWith(color: t.textMuted, height: 1.7),
                )
              : SynapMarkdownView(
                  data: block.text,
                  selectable: false,
                  onToggleTask: (taskIdx) => _toggleTaskInBlock(index, taskIdx),
                ),
        ),
      ),
    );
  }
}
