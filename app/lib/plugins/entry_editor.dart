import 'package:material_ui/material_ui.dart';

import 'ui_plugin.dart';

class EntryEditor extends StatefulWidget {
  const EntryEditor({
    super.key,
    required this.fields,
    required this.initial,
    required this.editing,
    required this.onSave,
  });
  final List<String> fields;
  final Map<String, dynamic> initial;
  final bool editing;
  final Future<void> Function(Map<String, dynamic>) onSave;
  @override
  State<EntryEditor> createState() => _EntryEditorState();
}

class _EntryEditorState extends State<EntryEditor> {
  late final _title = TextEditingController(
    text: widget.initial['title'] as String,
  );
  late final _body = TextEditingController(
    text: widget.initial['body'] as String,
  );
  late String _date = widget.initial['date'] as String;
  bool _saving = false;
  Object? _error;
  @override
  void dispose() {
    _title.dispose();
    _body.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    if (_saving) return;
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await widget.onSave({
        if (widget.fields.contains('title')) 'title': _title.text,
        if (widget.fields.contains('body')) 'body': _body.text,
        if (widget.fields.contains('date')) 'date': _date,
      });
      if (mounted) Navigator.of(context).pop(true);
    } catch (error) {
      if (mounted) {
        setState(() {
          _saving = false;
          _error = error;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) => PopScope<bool>(
    canPop: !_saving,
    child: AlertDialog(
      title: Text(widget.editing ? '编辑记录' : '新建记录'),
      scrollable: true,
      content: SizedBox(
        width: 440,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 16,
          children: [
            if (widget.fields.contains('title'))
              TextField(
                controller: _title,
                enabled: !_saving,
                decoration: const InputDecoration(
                  labelText: '标题',
                  border: OutlineInputBorder(),
                ),
              ),
            if (widget.fields.contains('body'))
              TextField(
                controller: _body,
                enabled: !_saving,
                minLines: 4,
                maxLines: 10,
                decoration: const InputDecoration(
                  labelText: '正文',
                  border: OutlineInputBorder(),
                ),
              ),
            if (widget.fields.contains('date'))
              ListTile(
                tileColor: Colors.transparent,
                contentPadding: EdgeInsets.zero,
                title: const Text('日期'),
                subtitle: Text(_date),
                trailing: const Icon(Icons.calendar_today_outlined),
                onTap: _saving
                    ? null
                    : () async {
                        var initialDate = DateUtils.dateOnly(
                          DateTime.tryParse(_date) ?? DateTime.now(),
                        );
                        final firstDate = DateTime(1900);
                        final lastDate = DateTime(2200, 12, 31);
                        if (initialDate.isBefore(firstDate)) {
                          initialDate = firstDate;
                        }
                        if (initialDate.isAfter(lastDate)) {
                          initialDate = lastDate;
                        }
                        final date = await showDatePicker(
                          context: context,
                          initialDate: initialDate,
                          firstDate: firstDate,
                          lastDate: lastDate,
                        );
                        if (mounted && date != null) {
                          setState(() => _date = calendarDate(date));
                        }
                      },
              ),
            if (_error != null)
              Text(
                '保存失败，$_error',
                style: TextStyle(color: Theme.of(context).colorScheme.error),
              ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _saving ? null : () => Navigator.of(context).pop(false),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: _saving ? null : _save,
          child: Text(_saving ? '正在保存…' : '保存'),
        ),
      ],
    ),
  );
}
