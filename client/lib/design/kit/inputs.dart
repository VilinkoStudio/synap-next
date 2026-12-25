part of '../synap_kit.dart';

/// 统一输入框。
class SynapTextField extends StatelessWidget {
  const SynapTextField({
    super.key,
    required this.controller,
    this.hintText,
    this.prefixIcon,
    this.suffixIcon,
    this.autofocus = false,
    this.focusNode,
    this.minLines,
    this.maxLines = 1,
    this.enabled = true,
    this.obscureText = false,
    this.autocorrect = true,
    this.enableSuggestions = true,
    this.fillColor,
    this.bare = false,
    this.textInputAction,
    this.onEditingComplete,
    this.onChanged,
    this.onSubmitted,
  });

  final TextEditingController controller;
  final String? hintText;
  final IconData? prefixIcon;
  final Widget? suffixIcon;
  final bool autofocus;
  final FocusNode? focusNode;
  final int? minLines;
  final int maxLines;
  final bool enabled;
  final bool obscureText;
  final bool autocorrect;
  final bool enableSuggestions;
  final Color? fillColor;

  /// 不画底色和边框，由外面的容器表示焦点。
  final bool bare;
  final TextInputAction? textInputAction;
  final VoidCallback? onEditingComplete;
  final ValueChanged<String>? onChanged;
  final ValueChanged<String>? onSubmitted;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final effectiveFill = fillColor ?? t.surfaceSubtleBg;
    return TextField(
      controller: controller,
      autofocus: autofocus,
      focusNode: focusNode,
      minLines: minLines,
      maxLines: obscureText ? 1 : maxLines,
      enabled: enabled,
      obscureText: obscureText,
      autocorrect: autocorrect,
      enableSuggestions: enableSuggestions,
      textInputAction: textInputAction,
      onEditingComplete: onEditingComplete,
      onChanged: onChanged,
      onSubmitted: onSubmitted,
      style: TextStyle(
        fontSize: bare ? 14.5 : 13.5,
        height: bare ? 1.5 : null,
        color: enabled ? t.textPrimary : t.textMuted,
      ),
      decoration: bare
          ? InputDecoration(
              hintText: hintText,
              hintMaxLines: 1,
              hintStyle: TextStyle(
                fontSize: 14.5,
                height: 1.5,
                color: t.textMuted,
              ),
              isDense: true,
              filled: false,
              border: InputBorder.none,
              enabledBorder: InputBorder.none,
              disabledBorder: InputBorder.none,
              focusedBorder: InputBorder.none,
              contentPadding: const EdgeInsets.symmetric(
                horizontal: 10,
                vertical: 8,
              ),
            )
          : InputDecoration(
        hintText: hintText,
        hintStyle: TextStyle(fontSize: 13.5, color: t.textMuted),
        prefixIcon: prefixIcon == null
            ? null
            : Icon(prefixIcon, size: 17, color: t.textMuted),
        prefixIconConstraints: const BoxConstraints(minWidth: 36, minHeight: 36),
        suffixIcon: suffixIcon,
        suffixIconConstraints: const BoxConstraints(minWidth: 36, minHeight: 36),
        isDense: true,
        filled: true,
        fillColor: enabled
            ? effectiveFill
            : effectiveFill.withValues(alpha: 0.55),
        contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        enabledBorder: OutlineInputBorder(
          borderRadius: BorderRadius.circular(t.controlRadius),
          borderSide: BorderSide(color: t.border, width: t.borderWidth),
        ),
        disabledBorder: OutlineInputBorder(
          borderRadius: BorderRadius.circular(t.controlRadius),
          borderSide: BorderSide(
            color: t.border.faded(0.6),
            width: t.borderWidth,
          ),
        ),
        focusedBorder: OutlineInputBorder(
          borderRadius: BorderRadius.circular(t.controlRadius),
          borderSide: BorderSide(color: t.accent, width: 1.4),
        ),
      ),
    );
  }
}
