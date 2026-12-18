part of 'live_terminal.dart';

class _Review extends StatefulWidget {
  const _Review({
    required this.entry,
    required this.ai,
    required this.session,
    required this.owner,
  });
  final LiveAiEntry entry;
  final AiController ai;
  final LiveSessionController session;
  final SynapBackend? owner;
  @override
  State<_Review> createState() => _ReviewState();
}

class _ReviewState extends State<_Review> {
  final edit = TextEditingController();
  late LiveAiEntry entry;
  SynapBackend? draft;
  RangeStore? store;
  List<WorkspacePage> pages = [];
  WorkspacePage? page;
  String? entityId, error;
  String lens = 'row';
  Map<String, dynamic>? changes, catalog;
  int generation = 0;
  bool busy = false,
      loading = true,
      showChanges = false,
      showSteps = false,
      stale = false;

  bool get active =>
      widget.owner != null && identical(widget.owner, widget.session.backend);
  bool get ready =>
      active &&
      !loading &&
      !busy &&
      !stale &&
      draft != null &&
      changes != null &&
      entry.status == 'awaiting_review';

  @override
  void initState() {
    super.initState();
    entry = widget.entry;
    widget.ai.addListener(updated);
    widget.session.addListener(sessionChanged);
    load();
  }

  void sessionChanged() {
    if (!active && mounted) setState(() => error = '已离开原来的库');
  }

  void updated() {
    final next = widget.ai.entries.where((e) => e.id == entry.id).firstOrNull;
    if (next == null || !active) return;
    final wasReady = entry.status == 'awaiting_review';
    setState(() => entry = next);
    if (!wasReady && entry.status == 'awaiting_review') load();
  }

  void selectPage(WorkspacePage? next) {
    entityId = null;
    page = next;
    store?.dispose();
    store = next?.openStore(draft!);
  }

  Future<void> load() async {
    final token = ++generation;
    setState(() {
      loading = true;
      error = null;
      changes = null;
      stale = false;
    });
    bool current() =>
        mounted &&
        active &&
        token == generation &&
        entry.status == 'awaiting_review';
    SynapBackend? candidate;
    try {
      final data =
          jsonDecode(
                await widget.ai.draftAction(
                  itemId: entry.id,
                  action: 'preview',
                ),
              )
              as Map<String, dynamic>;
      if (!current()) return;
      final backend = candidate = await widget.ai.openDraft(entry.draftId!);
      final cat = await backend.catalog();
      if (!current()) return;
      final affected = <WorkspacePage>[];
      if ((cat['projections'] as List? ?? []).any(
        (p) => p['name'] == workspaceAllPages,
      )) {
        final staged = await readWorkspacePages(
          backend,
          projection: workspaceAllPages,
        );
        if (!current()) return;
        final baseline = (await readWorkspacePages(
          widget.owner!,
          projection: workspaceAllPages,
        )).toSet();
        final samples = {
          for (final s in data['entities']?['sample'] as List? ?? []) s['id'],
        };
        final definitions = {
          for (final d in data['definitions'] as List? ?? []) d['key'],
        };
        final viewProjections = {
          for (final v in cat['views'] as List? ?? [])
            if (definitions.contains('view ${v['id']}'))
              v['match']?['projection'],
        };
        affected.addAll(
          staged.where(
            (p) =>
                samples.contains(p.id) ||
                (p.viewId != null &&
                    definitions.contains('view ${p.viewId}')) ||
                !baseline.contains(p) ||
                (p.entityId != null && samples.contains(p.entityId)) ||
                (p.projection != null &&
                    (definitions.contains('projection ${p.projection}') ||
                        viewProjections.contains(p.projection))),
          ),
        );
      }
      if (!current()) return;
      final previous = draft;
      setState(() {
        changes = data;
        catalog = cat;
        draft = backend;
        stale = data['main_moved'] == true;
        pages = affected;
        selectPage(
          pages.where((p) => p.id == page?.id).firstOrNull ?? pages.firstOrNull,
        );
        showChanges = pages.isEmpty;
        showSteps = false;
      });
      candidate = null;
      await previous?.close();
    } catch (e) {
      if (current()) setState(() => error = '$e');
    } finally {
      await candidate?.close();
      if (mounted && generation == token) setState(() => loading = false);
    }
  }

  Future<void> act(String action) async {
    if (!ready) return;
    final note = edit.text;
    if (action == 'revise' &&
        (note.trim().isEmpty || edit.value.composing.isValid)) {
      return;
    }
    setState(() {
      busy = true;
      error = null;
    });
    try {
      await widget.ai.draftAction(
        itemId: entry.id,
        action: action,
        followUp: action == 'revise' ? note.trim() : null,
      );
      if (!mounted || !active) return;
      if (action == 'revise') {
        if (edit.text == note) edit.clear();
      } else {
        Navigator.pop(context);
      }
    } catch (e) {
      if (mounted) setState(() => error = '$e');
      // A refused publish means the shown review is stale. Fetch it again
      // instead of retrying against the current contents.
      if (action == 'apply' && mounted) {
        await load();
        if (mounted) setState(() => error = '$e');
      }
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  void openSample(String id) {
    setState(() {
      entityId = id;
      showChanges = false;
    });
  }

  Widget preview() {
    final t = SynapTokens.of(context);
    if (draft == null || changes == null || !active) {
      return Center(
        child: Text(error ?? '正在读取草稿…', style: t.textStyle(SynapTextRole.body)),
      );
    }
    if (showChanges || page == null && entityId == null) {
      return SingleChildScrollView(
        padding: EdgeInsets.all(t.gap(SynapGap.md)),
        child: _ChangeList(changes!, onSelect: openSample),
      );
    }
    final target = entityId ?? page?.entityId;
    if (target != null) {
      return LiveEntityPageView(
        key: ValueKey((draft, target)),
        backend: draft!,
        entityId: target,
        pinnedViewId: entityId == null ? page?.viewId : null,
        catalog: catalog,
        onOpenEntity: openSample,
      );
    }
    return ListenableBuilder(
      listenable: store!,
      builder: (_, _) => LiveProjectionView(
        key: ValueKey((draft, page!.id)),
        page: page,
        lens: lens,
        onLensChanged: (next) => setState(() => lens = next),
        showHeading: false,
        preview: true,
        catalog: catalog,
        store: store!,
        onOpenEntity: openSample,
      ),
    );
  }

  @override
  void dispose() {
    widget.session.removeListener(sessionChanged);
    widget.ai.removeListener(updated);
    store?.dispose();
    draft?.close();
    edit.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final sm = t.gap(SynapGap.sm), md = t.gap(SynapGap.md);
    final content = Padding(
      padding: EdgeInsets.all(md),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  entry.profile == 'create' ? '试用新工具' : '审阅变更',
                  style: t.textStyle(SynapTextRole.title),
                ),
              ),
              SynapBadge(
                label: _status(entry),
                tone: entry.needsAttention ? SynapTone.warn : SynapTone.accent,
              ),
              SynapIconButton(
                icon: Icons.close,
                tooltip: '关闭审阅',
                onPressed: () => Navigator.pop(context),
              ),
            ],
          ),
          SizedBox(height: sm),
          SynapSurface(
            subtle: true,
            padding: EdgeInsets.all(sm),
            child: Row(
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        entry.text,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: t.textStyle(SynapTextRole.subtitle),
                      ),
                      if (changes != null)
                        Text(
                          _changeCounts(changes!),
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                    ],
                  ),
                ),
                if (changes != null && page != null)
                  SynapButton(
                    label: showChanges ? '返回预览' : '查看变更',
                    compact: true,
                    kind: SynapButtonKind.ghost,
                    onPressed: () => setState(() => showChanges = !showChanges),
                  ),
              ],
            ),
          ),
          if (stale)
            Padding(
              padding: EdgeInsets.only(top: sm),
              child: SelectableText(
                '当前库在这份草稿打开后已变化。请提交修正或丢弃草稿后重新整理。',
                style: t
                    .textStyle(SynapTextRole.caption)
                    .copyWith(color: t.danger),
              ),
            ),
          if (error ?? entry.error case final String message)
            Row(
              children: [
                Expanded(
                  child: ConstrainedBox(
                    constraints: BoxConstraints(maxHeight: t.toolbarHeight),
                    child: SingleChildScrollView(
                      child: SelectableText(
                        message,
                        style: t
                            .textStyle(SynapTextRole.caption)
                            .copyWith(color: t.danger),
                      ),
                    ),
                  ),
                ),
                if (active && !loading && entry.status == 'awaiting_review')
                  SynapButton(label: '重新预览', compact: true, onPressed: load),
              ],
            ),
          if (!showChanges && entityId != null)
            Align(
              alignment: Alignment.centerLeft,
              child: SynapButton(
                label: '返回草稿列表',
                icon: Icons.arrow_back,
                compact: true,
                kind: SynapButtonKind.ghost,
                onPressed: () => setState(() {
                  entityId = null;
                  showChanges = page == null;
                }),
              ),
            )
          else if (!showChanges && pages.isNotEmpty)
            Padding(
              padding: EdgeInsets.symmetric(vertical: sm),
              child: Row(
                children: [
                  Expanded(
                    child: SingleChildScrollView(
                      scrollDirection: Axis.horizontal,
                      child: Row(
                        children: [
                          for (final p in pages)
                            SynapButton(
                              label: p.title,
                              compact: true,
                              kind: p == page
                                  ? SynapButtonKind.secondary
                                  : SynapButtonKind.ghost,
                              onPressed: () => setState(() => selectPage(p)),
                            ),
                        ],
                      ),
                    ),
                  ),
                  if (page?.projection != null)
                    SynapSegment<String>(
                      value: lens,
                      items: const [
                        (
                          value: 'row',
                          label: '列表',
                          icon: Icons.view_agenda_outlined,
                        ),
                        (
                          value: 'card',
                          label: '卡片',
                          icon: Icons.dashboard_outlined,
                        ),
                      ],
                      onChanged: (v) => setState(() => lens = v),
                    ),
                ],
              ),
            ),
          Expanded(
            child: entry.isRunning && showSteps
                ? SingleChildScrollView(child: _StepTimeline(entry))
                : ExcludeFocus(
                    excluding: !ready,
                    child: IgnorePointer(ignoring: !ready, child: preview()),
                  ),
          ),
          const SynapDivider(),
          if (entry.isRunning) ...[
            _TaskCapsule(
              entry: entry,
              onTap: () => setState(() => showSteps = !showSteps),
            ),
          ],
          Padding(
            padding: EdgeInsets.symmetric(vertical: sm),
            child: Row(
              children: [
                Expanded(
                  child: _SubmitField(
                    input: edit,
                    enabled: ready,
                    hint: entry.isRunning ? '正在修改这份草稿…' : '在这份草稿上继续修改…',
                    onSubmit: () => act('revise'),
                  ),
                ),
                ValueListenableBuilder<TextEditingValue>(
                  valueListenable: edit,
                  builder: (_, value, _) => SynapIconButton(
                    icon: Icons.arrow_upward,
                    tooltip: '提交修正',
                    onPressed:
                        ready &&
                            !value.composing.isValid &&
                            value.text.trim().isNotEmpty
                        ? () => act('revise')
                        : null,
                  ),
                ),
              ],
            ),
          ),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              SynapButton(
                label: '丢弃',
                kind: SynapButtonKind.ghost,
                onPressed: ready ? () => act('discard') : null,
              ),
              SizedBox(width: sm),
              SynapButton(
                label: pages.isEmpty ? '应用变更' : '应用页面',
                kind: SynapButtonKind.primary,
                onPressed: ready ? () => act('apply') : null,
              ),
            ],
          ),
        ],
      ),
    );
    return Dialog(
      backgroundColor: t.surfaceBg,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(t.cardRadius),
      ),
      insetPadding: EdgeInsets.all(md),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 900, maxHeight: 760),
        // Keep the preview viewport usable when the software keyboard opens.
        // A single scrollable preserves the focused editor as insets change.
        child: LayoutBuilder(
          builder: (_, bounds) => SingleChildScrollView(
            primary: false,
            child: SizedBox(
              height: math.max(440.0, bounds.maxHeight),
              child: content,
            ),
          ),
        ),
      ),
    );
  }
}
