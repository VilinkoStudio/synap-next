import 'package:material_ui/material_ui.dart';

IconData pluginIcon(String name) => switch (name) {
  'checklist' => Icons.checklist_outlined,
  'calendar' => Icons.calendar_month_outlined,
  _ => Icons.notes_outlined,
};
