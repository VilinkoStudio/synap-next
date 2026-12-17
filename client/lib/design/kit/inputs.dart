part of '../synap_kit.dart';

/// 统一输入框。
class SynapTextField extends StatelessWidget {
  const SynapTextField({
    super.key,
    required this.controller,
    this.hintText,
    this.prefixIcon,
    this.autofocus = false,
    this.focusNode,
    this.minLines,
    this.maxLines = 1,
    this.enabled = true,
    this.textInputAction,
    this.onEditingComplete,
    this.onChanged,
    this.onSubmitted,
  });

  final TextEditingController controller;
  final String? hintText;
  final IconData? prefixIcon;
  final bool autofocus;
  final FocusNode? focusNode;
  final int? minLines;
  final int maxLines;
  final bool enabled;
  final TextInputAction? textInputAction;
  final VoidCallback? onEditingComplete;
  final ValueChanged<String>? onChanged;
  final ValueChanged<String>? onSubmitted;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return TextField(
      controller: controller,
      autofocus: autofocus,
      focusNode: focusNode,
      minLines: minLines,
      maxLines: maxLines,
      enabled: enabled,
      textInputAction: textInputAction,
      onEditingComplete: onEditingComplete,
      onChanged: onChanged,
      onSubmitted: onSubmitted,
      style: TextStyle(fontSize: 14, color: t.textPrimary),
      decoration: InputDecoration(
        hintText: hintText,
        hintStyle: TextStyle(fontSize: 14, color: t.textMuted),
        prefixIcon: prefixIcon == null
            ? null
            : Icon(prefixIcon, size: 18, color: t.textMuted),
        isDense: true,
        filled: true,
        fillColor: t.surfaceSubtleBg,
        contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        enabledBorder: OutlineInputBorder(
          borderRadius: BorderRadius.circular(t.controlRadius),
          borderSide: BorderSide(color: t.border, width: t.borderWidth),
        ),
        focusedBorder: OutlineInputBorder(
          borderRadius: BorderRadius.circular(t.controlRadius),
          borderSide: BorderSide(color: t.accent, width: 1.4),
        ),
      ),
    );
  }
}
