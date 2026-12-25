/// 宿主原子控件库（012 §七 的薄门面层）。
///
/// 所有内部场景、卡片、插件视图只依赖本文件和 `SynapTokens`：
/// - 业务页面零平台判断，写一份代码自动适配五端设计规范；
/// - 平台差异全部收敛在这里（Apple Cupertino / Windows Fluent / M3 / Yaru / Web）。
library;

import 'package:adwaitter/adwaitter.dart' as adw;
import 'package:fluent_ui/fluent_ui.dart' as fluent;
import 'package:flutter/cupertino.dart';
import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/material.dart';

import 'platform_style.dart';
import 'synap_tokens.dart';

part 'kit/buttons.dart';
part 'kit/select.dart';
part 'kit/inputs.dart';
part 'kit/surfaces.dart';
part 'kit/badges.dart';
