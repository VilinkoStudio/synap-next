# 给评测里的 agent

你在一个全新的 Synap 库里完成任务。要改数据，先用 `draft` 的 `open` 取得 ID。在 `describe` 和之后的业务读写中都传 `draft: ID`；要试用新插件，传同一个 ID 和 `install: true`，再 `describe` 这份草稿。审阅 `changeset` 后才 `apply`。不传 ID 操作的是 main，包括下面要求保留的摩擦笔记。

做任务的同时，把你**用起来不顺的地方**记下来。这是这次运行最重要的产出之一，和任务本身一样重要。

## 什么时候记

当场记，不要攒到最后：

* 报错看不懂，或者看懂了也不知道怎么改；
* 同一件事试了不止一次才成功；
* 文档或 `describe` 的说明和实际行为不一样；
* 你以为能做的事做不了，或者做到了但绕了远路。

## 怎么记

一条摩擦一个实体，库里已经装好了 `mem/note`，用 `construct` 工具记（schema `mem/note@1`）。**摩擦笔记写到 main（不传 `draft`）**：草稿会被丢弃，写进去的笔记会跟着消失：

```json
{
  "schema": "mem/note@1",
  "args": {
    "kind": "friction",
    "title": "一句话现象",
    "text": "现象：做了什么、看到什么（带调用或报错原文）\n期望：本来以为会怎样\n代价：多花了几次调用、绕了什么路",
    "tags": ["plugin"]
  }
}
```

`tags` 写相关的部分：`plugin`、`construct`、`call`、`projection`、`describe`、`error`、`docs`。

只写现象，不用提方案。“建议加一个 X”可以写在正文最后一行，但标题必须是现象。

## 结束前

写一条 `kind = "log"` 的 `mem/note`：做成了什么、没做成什么、最卡的一步是哪一步。然后正常结束，不要删除任何东西。
