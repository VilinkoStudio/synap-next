import 'package:flutter/material.dart';
import '../backend/live_session.dart';
import '../scene/scene_model.dart';

const contextProjection = 'synap.workspace/contexts';
const attentionProjection = 'synap.workspace/attention';
const noteSchema = 'synap.workspace/note@1';
typedef DirectoryItem = ({String id, String title, IconData icon});

List<DirectoryItem> workspaceDirectory(
  WorkspaceState demo,
  LiveSessionController live,
) => live.isLive
    ? [
        for (final p in live.pages)
          (id: p.id, title: p.title, icon: Icons.view_stream_outlined),
      ]
    : [for (final s in demo.scenes) (id: s.id, title: s.title, icon: s.icon)];
