import 'package:material_ui/material_ui.dart';

import '../../ai/ai_provider_store.dart';

class AiSettingsPage extends StatefulWidget {
  const AiSettingsPage({super.key});

  @override
  State<AiSettingsPage> createState() => _AiSettingsPageState();
}

class _AiSettingsPageState extends State<AiSettingsPage> {
  final _store = const AiProviderStore();
  late Future<List<AiProvider>> _providers = _store.load();
  bool _deleting = false;

  Future<void> _openProviderEditor(
    List<AiProvider> providers, {
    int? index,
  }) async {
    final updated = await showDialog<List<AiProvider>>(
      context: context,
      builder: (context) => _ProviderEditor(
        provider: index == null ? null : providers[index],
        onSave: (provider) async {
          final updated = [...providers];
          if (index == null) {
            updated.add(provider);
          } else {
            updated[index] = provider;
          }
          await _store.save(updated);
          return updated;
        },
      ),
    );
    if (mounted && updated != null) {
      setState(() {
        _providers = Future.value(updated);
      });
    }
  }

  Future<void> _deleteProvider(List<AiProvider> providers, int index) async {
    final provider = providers[index];
    final colors = Theme.of(context).colorScheme;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('删除服务商？'),
        content: Text('将移除「${provider.name}」及其配置。'),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: const Text('取消'),
          ),
          FilledButton(
            style: FilledButton.styleFrom(
              backgroundColor: colors.error,
              foregroundColor: colors.onError,
            ),
            onPressed: () => Navigator.of(context).pop(true),
            child: const Text('删除'),
          ),
        ],
      ),
    );
    if (!mounted || confirmed != true) return;

    setState(() => _deleting = true);
    final remaining = [...providers]..removeAt(index);
    try {
      await _store.save(remaining);
      if (mounted) {
        setState(() {
          _providers = Future.value(remaining);
        });
      }
    } catch (_) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(const SnackBar(content: Text('删除失败，请重试')));
      }
    } finally {
      if (mounted) setState(() => _deleting = false);
    }
  }

  Widget _providerMenu(List<AiProvider> providers, int index) {
    final colors = Theme.of(context).colorScheme;
    const width = 168.0;
    const padding = 4.0;
    const outerCorner = Radius.circular(12);
    const innerCorner = Radius.circular(4);
    ButtonStyle itemStyle(BorderRadius corners) => MenuItemButton.styleFrom(
      minimumSize: const Size(width - 2 * padding, 48),
      shape: RoundedRectangleBorder(borderRadius: corners),
    );

    return MenuAnchor(
      animated: true,
      crossAxisUnconstrained: false,
      alignmentOffset: const Offset(-width, 0),
      style: MenuStyle(
        alignment: AlignmentDirectional.bottomEnd,
        backgroundColor: WidgetStatePropertyAll(colors.surfaceContainerLow),
        elevation: const WidgetStatePropertyAll(3),
        shape: const WidgetStatePropertyAll(
          RoundedRectangleBorder(
            borderRadius: BorderRadius.all(Radius.circular(16)),
          ),
        ),
        padding: const WidgetStatePropertyAll(EdgeInsets.all(padding)),
        minimumSize: const WidgetStatePropertyAll(Size(width, 0)),
        maximumSize: const WidgetStatePropertyAll(Size(width, double.infinity)),
      ),
      menuChildren: [
        MenuItemButton(
          leadingIcon: const Icon(Icons.edit_outlined),
          style: itemStyle(
            const BorderRadius.vertical(top: outerCorner, bottom: innerCorner),
          ),
          onPressed: _deleting
              ? null
              : () => _openProviderEditor(providers, index: index),
          child: const Text('编辑'),
        ),
        MenuItemButton(
          leadingIcon: const Icon(Icons.delete_outline),
          style: itemStyle(
            const BorderRadius.vertical(top: innerCorner, bottom: outerCorner),
          ),
          onPressed: _deleting ? null : () => _deleteProvider(providers, index),
          child: const Text('删除'),
        ),
      ],
      builder: (context, controller, child) => IconButton(
        tooltip: '更多操作',
        color: colors.onSurfaceVariant,
        icon: const Icon(Icons.more_vert),
        onPressed: _deleting
            ? null
            : () => controller.isOpen ? controller.close() : controller.open(),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return FutureBuilder(
      future: _providers,
      builder: (context, snapshot) {
        final providers = snapshot.data;
        return PopScope<void>(
          canPop: !_deleting,
          child: Scaffold(
            appBar: AppBar(title: const Text('AI 设置'), animateColor: true),
            floatingActionButton: FloatingActionButton.extended(
              onPressed: providers == null || _deleting
                  ? null
                  : () => _openProviderEditor(providers),
              icon: const Icon(Icons.add),
              label: const Text('添加服务商'),
            ),
            body: SafeArea(
              top: false,
              child: _buildList(providers, snapshot.hasError),
            ),
          ),
        );
      },
    );
  }

  Widget _buildList(List<AiProvider>? providers, bool hasError) {
    if (hasError) {
      return Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const Text('无法读取服务商配置'),
            TextButton(
              onPressed: () => setState(() {
                _providers = _store.load();
              }),
              child: const Text('重试'),
            ),
          ],
        ),
      );
    }
    if (providers == null) {
      return const Center(child: CircularProgressIndicator());
    }
    if (providers.isEmpty) {
      return const Center(child: Text('暂无服务商'));
    }

    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return Align(
      alignment: Alignment.topCenter,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 560),
        child: ListView.separated(
          primary: false,
          padding: const EdgeInsets.fromLTRB(16, 16, 16, 96),
          itemCount: providers.length,
          separatorBuilder: (context, index) => const SizedBox(height: 2),
          itemBuilder: (context, index) {
            final provider = providers[index];
            return Material(
              color: theme.listTileTheme.tileColor,
              borderRadius: BorderRadius.vertical(
                top: Radius.circular(index == 0 ? 16 : 4),
                bottom: Radius.circular(index == providers.length - 1 ? 16 : 4),
              ),
              clipBehavior: Clip.antiAlias,
              child: ListTile(
                contentPadding: const EdgeInsetsDirectional.fromSTEB(
                  16,
                  0,
                  12,
                  0,
                ),
                tileColor: Colors.transparent,
                leading: Icon(Icons.cloud_outlined, color: colors.primary),
                title: Text(provider.name),
                subtitle: Text(
                  provider.baseUrl,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
                trailing: _providerMenu(providers, index),
                onTap: _deleting
                    ? null
                    : () => _openProviderEditor(providers, index: index),
              ),
            );
          },
        ),
      ),
    );
  }
}

class _ProviderEditor extends StatefulWidget {
  const _ProviderEditor({required this.provider, required this.onSave});

  final AiProvider? provider;
  final Future<List<AiProvider>> Function(AiProvider) onSave;

  @override
  State<_ProviderEditor> createState() => _ProviderEditorState();
}

class _ProviderEditorState extends State<_ProviderEditor> {
  final _form = GlobalKey<FormState>();
  late final _name = TextEditingController(text: widget.provider?.name);
  late final _baseUrl = TextEditingController(text: widget.provider?.baseUrl);
  late final _apiKey = TextEditingController(text: widget.provider?.apiKey);
  bool _obscureKey = true;
  bool _saving = false;
  bool _saveFailed = false;

  @override
  void dispose() {
    _name.dispose();
    _baseUrl.dispose();
    _apiKey.dispose();
    super.dispose();
  }

  String? _validateUrl(String? value) {
    final url = Uri.tryParse(value?.trim() ?? '');
    if (url == null ||
        (url.scheme != 'http' && url.scheme != 'https') ||
        url.host.isEmpty ||
        url.userInfo.isNotEmpty ||
        url.hasFragment) {
      return '请输入完整的 HTTP 或 HTTPS 地址';
    }
    return null;
  }

  Future<void> _save() async {
    if (_saving || !_form.currentState!.validate()) return;
    FocusScope.of(context).unfocus();
    setState(() {
      _saving = true;
      _saveFailed = false;
    });
    try {
      final providers = await widget.onSave(
        AiProvider(
          name: _name.text.trim(),
          baseUrl: _baseUrl.text.trim(),
          apiKey: _apiKey.text.trim(),
        ),
      );
      if (mounted) Navigator.of(context).pop(providers);
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _saving = false;
        _saveFailed = true;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final fields = [
      TextFormField(
        controller: _name,
        enabled: !_saving,
        textInputAction: TextInputAction.next,
        decoration: const InputDecoration(
          border: OutlineInputBorder(),
          labelText: '服务商名称',
        ),
        validator: (value) =>
            value == null || value.trim().isEmpty ? '请输入服务商名称' : null,
      ),
      const SizedBox(height: 16),
      TextFormField(
        controller: _baseUrl,
        enabled: !_saving,
        keyboardType: TextInputType.url,
        textInputAction: TextInputAction.next,
        autocorrect: false,
        decoration: const InputDecoration(
          border: OutlineInputBorder(),
          labelText: '基础链接',
          hintText: 'https://api.example.com/v1',
        ),
        validator: _validateUrl,
      ),
      const SizedBox(height: 16),
      TextFormField(
        controller: _apiKey,
        enabled: !_saving,
        obscureText: _obscureKey,
        enableSuggestions: false,
        autocorrect: false,
        onFieldSubmitted: (_) => _save(),
        decoration: InputDecoration(
          border: const OutlineInputBorder(),
          labelText: 'API Key（可选）',
          suffixIcon: IconButton(
            tooltip: _obscureKey ? '显示 API Key' : '隐藏 API Key',
            onPressed: _saving
                ? null
                : () => setState(() => _obscureKey = !_obscureKey),
            icon: Icon(
              _obscureKey
                  ? Icons.visibility_outlined
                  : Icons.visibility_off_outlined,
            ),
          ),
        ),
      ),
      if (_saveFailed) ...[
        const SizedBox(height: 12),
        Semantics(
          liveRegion: true,
          child: Text(
            '保存失败，请重试',
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
        ),
      ],
    ];
    return PopScope<List<AiProvider>>(
      canPop: !_saving,
      child: Form(
        key: _form,
        child: AlertDialog(
          title: Text(widget.provider == null ? '添加服务商' : '编辑服务商'),
          scrollable: true,
          content: SizedBox(
            width: 400,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: fields,
            ),
          ),
          actions: [
            TextButton(
              onPressed: _saving ? null : () => Navigator.of(context).pop(),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: _saving ? null : _save,
              child: Text(_saving ? '正在保存…' : '保存'),
            ),
          ],
        ),
      ),
    );
  }
}
