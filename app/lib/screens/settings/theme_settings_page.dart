import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../../theme/theme_palette.dart';
import 'settings_list.dart';

class ThemeSettingsPage extends StatefulWidget {
  const ThemeSettingsPage({
    super.key,
    required this.initialThemeMode,
    required this.onThemeModeChanged,
    required this.initialPalette,
    required this.onPaletteChanged,
  });

  final ThemeMode initialThemeMode;
  final ValueChanged<ThemeMode> onThemeModeChanged;
  final ThemePalette initialPalette;
  final ValueChanged<ThemePalette> onPaletteChanged;

  @override
  State<ThemeSettingsPage> createState() => _ThemeSettingsPageState();
}

class _ThemeSettingsPageState extends State<ThemeSettingsPage> {
  late ThemeMode _themeMode = widget.initialThemeMode;
  late ThemePalette _palette = widget.initialPalette;

  void _changePalette(ThemePalette palette) {
    setState(() => _palette = palette);
    widget.onPaletteChanged(palette);
  }

  // Material 3 Expressive segmented list shape and spacing tokens.
  static const _outerCorner = Radius.circular(16);
  static const _innerCorner = Radius.circular(4);
  static const _segmentGap = 2.0;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    const options = [
      (
        mode: ThemeMode.system,
        label: '跟随系统',
        icon: Icons.brightness_auto_outlined,
      ),
      (mode: ThemeMode.light, label: '浅色', icon: Icons.light_mode_outlined),
      (mode: ThemeMode.dark, label: '深色', icon: Icons.dark_mode_outlined),
    ];

    return Scaffold(
      appBar: AppBar(title: const Text('主题设置'), animateColor: true),
      body: SafeArea(
        top: false,
        child: SettingsList(
          children: [
            const _SettingsSectionTitle('主题模式'),
            RadioGroup<ThemeMode>(
              groupValue: _themeMode,
              onChanged: (mode) {
                if (mode == null) return;
                setState(() => _themeMode = mode);
                widget.onThemeModeChanged(mode);
              },
              child: Column(
                spacing: _segmentGap,
                children: options.indexed.map((entry) {
                  final (index, option) = entry;
                  final selected = option.mode == _themeMode;

                  return Material(
                    color: selected
                        ? colors.secondaryContainer
                        : theme.listTileTheme.tileColor,
                    shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.vertical(
                        top: index == 0 || selected
                            ? _outerCorner
                            : _innerCorner,
                        bottom: index == options.length - 1 || selected
                            ? _outerCorner
                            : _innerCorner,
                      ),
                    ),
                    clipBehavior: Clip.antiAlias,
                    child: RadioListTile<ThemeMode>(
                      value: option.mode,
                      selected: selected,
                      tileColor: Colors.transparent,
                      selectedTileColor: Colors.transparent,
                      controlAffinity: ListTileControlAffinity.trailing,
                      contentPadding: const EdgeInsets.symmetric(
                        horizontal: 16,
                      ),
                      secondary: Icon(option.icon, color: colors.primary),
                      title: Text(
                        option.label,
                        style: TextStyle(
                          color: selected
                              ? colors.onSecondaryContainer
                              : colors.onSurface,
                        ),
                      ),
                    ),
                  );
                }).toList(),
              ),
            ),
            const SizedBox(height: 24),
            const _SettingsSectionTitle('颜色'),
            _PaletteMenu<AccentColor>(
              label: '强调色',
              icon: Icons.color_lens_outlined,
              options: AccentColor.values,
              selected: _palette.accent,
              optionLabel: (option) => option.label,
              optionIcon: (option) => option.color == null
                  ? const Icon(Icons.wallpaper_outlined)
                  : Icon(Icons.circle, color: option.color),
              onSelected: (accent) =>
                  _changePalette((accent: accent, style: _palette.style)),
              tileRadius: const BorderRadius.vertical(
                top: _outerCorner,
                bottom: _innerCorner,
              ),
            ),
            const SizedBox(height: _segmentGap),
            _PaletteMenu<PaletteStyle>(
              label: '色彩风格',
              icon: Icons.style_outlined,
              options: PaletteStyle.values,
              selected: _palette.style,
              optionLabel: (option) => option.label,
              onSelected: (style) =>
                  _changePalette((accent: _palette.accent, style: style)),
              tileRadius: const BorderRadius.vertical(
                top: _innerCorner,
                bottom: _outerCorner,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _SettingsSectionTitle extends StatelessWidget {
  const _SettingsSectionTitle(this.label);

  final String label;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsetsDirectional.fromSTEB(16, 0, 16, 12),
      child: Text(
        label,
        style: theme.textTheme.titleSmall?.copyWith(
          color: theme.colorScheme.primary,
        ),
      ),
    );
  }
}

class _PaletteMenu<T> extends StatefulWidget {
  const _PaletteMenu({
    required this.label,
    required this.icon,
    required this.options,
    required this.selected,
    required this.optionLabel,
    required this.onSelected,
    required this.tileRadius,
    this.optionIcon,
  });

  final String label;
  final IconData icon;
  final List<T> options;
  final T selected;
  final String Function(T) optionLabel;
  final Widget Function(T)? optionIcon;
  final ValueChanged<T> onSelected;
  final BorderRadius tileRadius;

  @override
  State<_PaletteMenu<T>> createState() => _PaletteMenuState<T>();
}

class _PaletteMenuState<T> extends State<_PaletteMenu<T>> {
  static const _menuWidth = 240.0;
  static const _menuHeightLimit = 400.0;
  static const _menuPadding = 4.0;

  final _controller = MenuController();
  final _anchorKey = GlobalKey();
  double _maximumMenuHeight = _menuHeightLimit;

  void _toggleMenu() {
    if (_controller.isOpen) {
      _controller.close();
      return;
    }
    final anchor = _anchorKey.currentContext!.findRenderObject()! as RenderBox;
    final anchorBottom = anchor.localToGlobal(Offset(0, anchor.size.height)).dy;
    final viewport = MediaQuery.of(Overlay.of(context).context);
    final availableHeight =
        viewport.size.height -
        math.max(viewport.padding.bottom, viewport.viewInsets.bottom) -
        anchorBottom;
    final maxHeight = math.min(
      _menuHeightLimit,
      math.max(kMinInteractiveDimension + 2 * _menuPadding, availableHeight),
    );
    if (_maximumMenuHeight == maxHeight) {
      _controller.open();
      return;
    }
    setState(() => _maximumMenuHeight = maxHeight);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && !_controller.isOpen) _controller.open();
    });
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final width = math.min(_menuWidth, MediaQuery.sizeOf(context).width - 48);
    final menu = MenuAnchor(
      key: _anchorKey,
      controller: _controller,
      animated: true,
      crossAxisUnconstrained: false,
      // MenuAnchor positions the popup's start edge at the anchor's end.
      alignmentOffset: Offset(-width, 0),
      style: MenuStyle(
        alignment: AlignmentDirectional.bottomEnd,
        backgroundColor: WidgetStatePropertyAll(colors.surfaceContainer),
        shape: const WidgetStatePropertyAll(
          RoundedRectangleBorder(
            borderRadius: BorderRadius.all(Radius.circular(12)),
          ),
        ),
        padding: const WidgetStatePropertyAll(EdgeInsets.all(_menuPadding)),
        minimumSize: WidgetStatePropertyAll(Size(width, 0)),
        maximumSize: WidgetStatePropertyAll(Size(width, _maximumMenuHeight)),
      ),
      menuChildren: [
        for (final option in widget.options)
          Semantics(
            selected: option == widget.selected,
            child: MenuItemButton(
              leadingIcon: widget.optionIcon?.call(option),
              trailingIcon: option == widget.selected
                  ? const Icon(Icons.check)
                  : const SizedBox(width: 24),
              style: MenuItemButton.styleFrom(
                minimumSize: Size(width - 2 * _menuPadding, 48),
                backgroundColor: option == widget.selected
                    ? colors.secondaryContainer
                    : null,
                foregroundColor: option == widget.selected
                    ? colors.onSecondaryContainer
                    : colors.onSurface,
                shape: const RoundedRectangleBorder(
                  borderRadius: BorderRadius.all(Radius.circular(8)),
                ),
              ),
              onPressed: () => widget.onSelected(option),
              child: Text(widget.optionLabel(option)),
            ),
          ),
      ],
      builder: (context, controller, child) => IconButton(
        tooltip: controller.isOpen ? '收起${widget.label}' : '展开${widget.label}',
        color: colors.onSurfaceVariant,
        icon: AnimatedRotation(
          turns: controller.isOpen ? 0.5 : 0,
          duration: const Duration(milliseconds: 150),
          child: const Icon(Icons.expand_more_rounded),
        ),
        onPressed: _toggleMenu,
      ),
    );
    return Material(
      color: theme.listTileTheme.tileColor,
      borderRadius: widget.tileRadius,
      clipBehavior: Clip.antiAlias,
      child: ListTile(
        tileColor: Colors.transparent,
        // The arrow's tap target is 8 dp wider than the radio control.
        contentPadding: const EdgeInsetsDirectional.fromSTEB(16, 0, 12, 0),
        leading: Icon(widget.icon, color: colors.primary),
        title: Text(widget.label),
        subtitle: Text(
          widget.optionLabel(widget.selected),
          style: TextStyle(color: colors.onSurfaceVariant),
        ),
        trailing: menu,
        onTap: _toggleMenu,
      ),
    );
  }
}
