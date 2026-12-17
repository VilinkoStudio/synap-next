part of '../declarative_view.dart';

SynapGap _gapOf(Object? raw) => switch ('$raw') {
  'xs' => SynapGap.xs,
  'sm' => SynapGap.sm,
  'md' => SynapGap.md,
  'lg' => SynapGap.lg,
  _ => SynapGap.sm,
};

CrossAxisAlignment _crossAlign(Object? raw) => switch ('$raw') {
  'center' => CrossAxisAlignment.center,
  'end' => CrossAxisAlignment.end,
  'stretch' => CrossAxisAlignment.stretch,
  _ => CrossAxisAlignment.start,
};

MainAxisAlignment _mainAlign(Object? raw) => switch ('$raw') {
  'center' => MainAxisAlignment.center,
  'end' => MainAxisAlignment.end,
  _ => MainAxisAlignment.start,
};

SynapTextRole _roleOf(Object? raw) => switch ('$raw') {
  'title' => SynapTextRole.title,
  'subtitle' => SynapTextRole.subtitle,
  'caption' => SynapTextRole.caption,
  'code' => SynapTextRole.code,
  _ => SynapTextRole.body,
};

SynapTone _toneOf(Object? raw) => switch ('$raw') {
  'accent' => SynapTone.accent,
  'ok' => SynapTone.ok,
  'warn' => SynapTone.warn,
  'danger' => SynapTone.danger,
  _ => SynapTone.neutral,
};

SynapButtonKind _buttonKindOf(Object? raw) => switch ('$raw') {
  'primary' => SynapButtonKind.primary,
  'ghost' => SynapButtonKind.ghost,
  'danger' => SynapButtonKind.danger,
  _ => SynapButtonKind.secondary,
};

Density? _densityOf(Object? raw) => switch ('$raw') {
  'chip' => Density.chip,
  'row' => Density.row,
  'card' => Density.card,
  'page' => Density.page,
  _ => null,
};

IconData? _iconOf(Object? raw) {
  if (raw is! String) return null;
  return switch (raw) {
    'add' || 'plus' => Icons.add_rounded,
    'edit' => Icons.edit_outlined,
    'delete' => Icons.delete_outline_rounded,
    'refresh' => Icons.refresh_rounded,
    'open' || 'external' => Icons.open_in_new_rounded,
    'star' => Icons.star_rounded,
    'check' => Icons.check_rounded,
    'close' => Icons.close_rounded,
    _ => null,
  };
}
