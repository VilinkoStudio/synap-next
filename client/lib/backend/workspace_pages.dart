import 'dart:async';

import 'synap_backend.dart';

const workspacePages = 'synap.workspace/pages';
const workspacePageSchema = 'synap.workspace/page@1';

typedef WorkspacePage = ({
  String id,
  String title,
  String projection,
  String? viewId,
});

const builtinPageTitles = {
  'sys/timeline': '时间线',
  'synap.workspace/attention': '待处理',
  'synap.workspace/contexts': '全部情景',
};

WorkspacePage pageFromRow(Map row) => (
  id: row['id'][r'$ref'] as String,
  title: row['title'] as String,
  projection: row['projection'] as String,
  viewId: row['view_id'] as String?,
);

Map<String, dynamic> _query(String? after) => {
  'pages': {
    'projection': workspacePages,
    'window': {'kind': 'page', 'limit': 100, 'after': ?after},
  },
};

Future<List<WorkspacePage>> readWorkspacePages(SynapBackend backend) async {
  final pages = <WorkspacePage>[];
  String? after;
  do {
    final frame = await backend.read(_query(after));
    final result = frame['results']['pages'];
    for (final row in result['rows']) {
      pages.add(pageFromRow(row['value'] as Map));
    }
    after = result['next'] as String?;
  } while (after != null);
  return pages;
}

/// Subscribe to each directory window. When a page boundary moves, re-anchor
/// all later subscriptions before publishing the new directory.
Stream<List<WorkspacePage>> watchWorkspacePages(SynapBackend backend) {
  late final StreamController<List<WorkspacePage>> output;
  final subscriptions = <StreamSubscription<WatchFrame>>[];
  final windows = <List<WorkspacePage>>[];
  final anchors = <String?>[];

  void subscribe(int index, String? after) {
    anchors.add(after);
    subscriptions.add(
      backend
          .watch(_query(after))
          .listen(
            (frame) {
              if (index >= anchors.length ||
                  anchors[index] != after ||
                  output.isClosed) {
                return;
              }
              if (frame['type'] == 'error') {
                output.addError(StateError('${frame['error']}'));
                return;
              }
              final result = frame['results']['pages'];
              final rows = [
                for (final row in result['rows'])
                  pageFromRow(row['value'] as Map),
              ];
              if (windows.length == index) {
                windows.add(rows);
              } else {
                windows[index] = rows;
              }
              final next = result['next'] as String?;
              if (index + 1 < anchors.length && anchors[index + 1] != next) {
                while (subscriptions.length > index + 1) {
                  subscriptions.removeLast().cancel();
                  anchors.removeLast();
                }
                windows.length = index + 1;
              }
              if (next != null && anchors.length == index + 1) {
                subscribe(index + 1, next);
              } else if (windows.length == anchors.length) {
                output.add([for (final window in windows) ...window]);
              }
            },
            onError: output.addError,
            onDone: () {
              if (!output.isClosed &&
                  index < anchors.length &&
                  anchors[index] == after) {
                output.addError(StateError('页面目录订阅已断开'));
              }
            },
          ),
    );
  }

  output = StreamController(
    onListen: () => subscribe(0, null),
    onCancel: () async {
      anchors.clear();
      await Future.wait([
        for (final subscription in subscriptions) subscription.cancel(),
      ]);
    },
  );
  return output.stream;
}
