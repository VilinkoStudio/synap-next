part of '../live_host_views.dart';

class _LiveTextEditDialog extends StatefulWidget {
  const _LiveTextEditDialog({
    required this.title,
    required this.initial,
    required this.maxLines,
    required this.onSave,
  });

  final String title;
  final String initial;
  final int maxLines;
  final Future<void> Function(String) onSave;

  @override
  State<_LiveTextEditDialog> createState() => _LiveTextEditDialogState();
}

class _LiveTextEditDialogState extends State<_LiveTextEditDialog> {
  late final TextEditingController _ctrl = TextEditingController(
    text: widget.initial,
  );
  String? _err;

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text(widget.title),
      content: SizedBox(
        width: 520,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            SynapTextField(
              controller: _ctrl,
              maxLines: widget.maxLines,
              autofocus: true,
            ),
            if (_err != null) ...[
              const SizedBox(height: 8),
              Text(_err!, style: const TextStyle(color: Colors.red)),
            ],
          ],
        ),
      ),
      actions: [
        SynapButton(
          label: '取消',
          kind: SynapButtonKind.ghost,
          compact: true,
          onPressed: () => Navigator.pop(context),
        ),
        SynapButton(
          label: '保存',
          kind: SynapButtonKind.primary,
          compact: true,
          onPressed: () async {
            try {
              await widget.onSave(_ctrl.text);
              if (context.mounted) Navigator.pop(context);
            } catch (e) {
              if (mounted) setState(() => _err = '$e');
            }
          },
        ),
      ],
    );
  }
}
