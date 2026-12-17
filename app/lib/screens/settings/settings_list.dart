import 'package:material_ui/material_ui.dart';

class SettingsList extends StatelessWidget {
  const SettingsList({super.key, required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    return Align(
      alignment: Alignment.topCenter,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 560),
        child: ListView(
          primary: false,
          padding: const EdgeInsets.all(16),
          children: children,
        ),
      ),
    );
  }
}
