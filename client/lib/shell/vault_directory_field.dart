import 'package:flutter/material.dart';
import '../backend/vault_maintenance.dart';
import '../design/synap_kit.dart';

/// A path remains editable on platforms without a native directory chooser.
class VaultDirectoryField extends StatelessWidget {
  const VaultDirectoryField({
    super.key,
    required this.controller,
    required this.label,
    this.enabled = true,
    this.newDirectory = false,
    required this.onError,
  });
  final TextEditingController controller;
  final String label;
  final bool enabled;
  final bool newDirectory;
  final void Function(Object) onError;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(label),
      const SizedBox(height: 6),
      TextField(
        controller: controller,
        enabled: enabled,
        decoration: const InputDecoration(hintText: '完整目录路径', isDense: true),
      ),
      if (canChooseVaultDirectory) ...[
        const SizedBox(height: 6),
        SynapButton(
          label: newDirectory ? '选择存放位置' : '选择目录',
          icon: Icons.folder_open,
          onPressed: !enabled
              ? null
              : () async {
                  try {
                    final path = await chooseVaultDirectory();
                    if (context.mounted && path != null) {
                      controller.text = newDirectory
                          ? '$path/synap-${DateTime.now().millisecondsSinceEpoch}'
                          : path;
                    }
                  } catch (error) {
                    if (context.mounted) onError(error);
                  }
                },
        ),
      ],
    ],
  );
}
