import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

/// Browser locations belong to the workspace. Dialogs and sheets stay transient.
class WorkspaceRouter extends RouterDelegate<Uri>
    with ChangeNotifier, PopNavigatorRouterDelegateMixin<Uri> {
  WorkspaceRouter(this.workspace);
  final Widget workspace;
  @override
  final navigatorKey = GlobalKey<NavigatorState>();
  void Function(Uri)? onNavigate;
  Uri? incoming;
  Uri _location = Uri(path: '/');

  @override
  Uri get currentConfiguration => _location;

  @override
  Future<void> setNewRoutePath(Uri configuration) {
    _location = configuration;
    incoming = configuration;
    onNavigate?.call(configuration);
    return SynchronousFuture(null);
  }

  void publish(Uri location) {
    if (_location == location) return;
    _location = location;
    notifyListeners();
  }

  @override
  Widget build(BuildContext context) => Navigator(
    key: navigatorKey,
    pages: [
      MaterialPage<void>(key: const ValueKey('workspace'), child: workspace),
    ],
    onDidRemovePage: (_) {},
  );
}

class WorkspaceLocationParser extends RouteInformationParser<Uri> {
  const WorkspaceLocationParser();
  @override
  Future<Uri> parseRouteInformation(RouteInformation routeInformation) =>
      SynchronousFuture(routeInformation.uri);
  @override
  RouteInformation restoreRouteInformation(Uri configuration) =>
      RouteInformation(uri: configuration);
}
