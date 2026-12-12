import 'package:flutter/material.dart';
import '../backend/live_session.dart';

const contextProjection = 'synap.workspace/contexts';
const attentionProjection = 'synap.workspace/attention';
const noteSchema = 'synap.workspace/note@1';
typedef DirectoryItem = ({String id, String title, IconData icon});

/// 桌面侧栏 / 搜索 / 移动浏览共用的工作区目录：直接平铺当前库的页面。
List<DirectoryItem> workspaceDirectory(LiveSessionController live) => [
  for (final p in live.pages)
    (id: p.id, title: p.title, icon: Icons.view_stream_outlined),
];
