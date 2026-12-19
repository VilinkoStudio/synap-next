part of '../declarative_view.dart';

typedef PageTab = ({
  String label,
  String projection,
  List<Object?>? prefix,
  Density density,
});

typedef PageCreate = ({
  String label,
  String schema,
  String primary,
  Map<String, dynamic> presets,
});

/// A page-sized layout of existing nodes. Only consume a whole, explicit
/// tab group: mixed layouts must retain all their ordinary widgets.
class PageTabs {
  const PageTabs._(this.tabs, this.actions);

  final List<PageTab> tabs;
  final List<PageCreate> actions;

  static ViewMeta? root(Iterable<ViewMatch> matches, String? pinned) {
    final root = matches.where((v) => v.meta.slot == 'root').firstOrNull?.meta;
    return pinned == null || pinned == root?.id ? root : null;
  }

  static PageTabs? bind(Map<String, dynamic>? ast, ViewData data) {
    if (ast == null || ast[r'$node'] != 'col') return null;
    final children = ast['children'];
    if (children is! List) return null;
    final scope = _Scope(data, Density.page);
    final tabs = <PageTab>[];
    final actions = <PageCreate>[];
    for (final node in children) {
      switch (node) {
        case {
          r'$node': 'section',
          'title': String title,
          'child':
              {
                r'$node': 'container',
                'lens': 'tab',
                'projection': String name,
              } &&
              final container,
        }:
          if (node['collapsible'] == true ||
              title.trim().isEmpty ||
              name.isEmpty) {
            return null;
          }
          final raw = _eval(container['key_prefix'], scope);
          final prefix = _keyPrefixOf(raw);
          if (container['key_prefix'] != null && prefix == null) return null;
          tabs.add((
            label: title,
            projection: name,
            prefix: prefix,
            density: _densityOf(container['item_density']) ?? Density.row,
          ));
        case {
          r'$node': 'button',
          'label': String label,
          'on_tap': {
            r'$node': 'construct',
            'schema': String schema,
            'args': Map args,
          },
        }:
          String? primary;
          final presets = <String, dynamic>{};
          for (final entry in args.entries) {
            if (entry.value case {r'$node': 'param', 'name': 'input'}) {
              if (primary != null) return null;
              primary = entry.key as String;
            } else {
              presets[entry.key as String] = _eval(entry.value, scope);
            }
          }
          if (primary == null || label.trim().isEmpty) return null;
          actions.add((
            label: label,
            schema: schema,
            primary: primary,
            presets: presets,
          ));
        default:
          return null;
      }
    }
    return tabs.isEmpty ? null : PageTabs._(tabs, actions);
  }
}
