//! `report.md`: the human-readable batch summary, in Chinese.
//!
//! Pure rendering over finished attempts: header, per-task table, anomalies,
//! friction notes grouped by task, and repeated tool-error segments.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::batch::{AttemptOutput, BatchSummary, PhaseRecord};
use crate::recall::RecallScore;

/// One anomalous run: why it is listed plus the tail of its `node.log`.
pub struct Anomaly {
    /// Run directory name, e.g. `grades-basic-2`.
    pub dir: String,
    /// Short reasons, e.g. `node_crashed`, `reopen_ok = false`.
    pub reasons: Vec<String>,
    /// Last lines of `node.log` (may be empty when there is no log).
    pub log_tail: String,
}

pub fn render(summary: &BatchSummary, outputs: &[AttemptOutput], anomalies: &[Anomaly]) -> String {
    let mut report = String::new();
    header(&mut report, summary, outputs);
    task_table(&mut report, outputs);
    recall_section(&mut report, outputs);
    anomaly_section(&mut report, anomalies);
    friction_section(&mut report, outputs);
    error_section(&mut report, outputs);
    report
}

fn header(report: &mut String, summary: &BatchSummary, outputs: &[AttemptOutput]) {
    let _ = writeln!(report, "# 批量评测报告");
    let _ = writeln!(report);
    let _ = writeln!(report, "- commit：`{}`{}", summary.commit, summary.dirty);
    match &summary.model {
        Some(model) => {
            let _ = writeln!(report, "- 模型：`{model}`");
        }
        None => {
            let _ = writeln!(report, "- 模型：dry-agent（未调模型）");
        }
    }
    let _ = writeln!(
        report,
        "- 运行数：{}（场景 {} 个）",
        outputs.len(),
        summary.scenarios.len()
    );
    let _ = writeln!(report, "- 耗时：{}", format_duration(summary.elapsed_ms));
    let _ = writeln!(report, "- 输出目录：`{}`", summary.out_dir);
    let _ = writeln!(report);
}

fn task_table(report: &mut String, outputs: &[AttemptOutput]) {
    let _ = writeln!(report, "## 各场景");
    let _ = writeln!(report);
    let _ = writeln!(
        report,
        "| 场景 | 次数 | 通过 | 崩溃 | 重开失败 | 有 issue | 平均调用 | 平均报错 |"
    );
    let _ = writeln!(report, "| --- | --- | --- | --- | --- | --- | --- | --- |");
    let mut by_task: BTreeMap<&str, Vec<&AttemptOutput>> = BTreeMap::new();
    for output in outputs {
        by_task
            .entry(output.record.task.as_str())
            .or_default()
            .push(output);
    }
    for (task, runs) in &by_task {
        let checked = runs.iter().filter(|run| run.record.checked).count();
        let passed = runs.iter().filter(|run| run.record.passed).count();
        let passed_cell = if checked == 0 {
            "—".to_owned()
        } else {
            format!("{passed}/{checked}")
        };
        let crashed = runs.iter().filter(|run| run.record.node_crashed).count();
        let reopen_failed = runs
            .iter()
            .filter(|run| run.record.reopen_ok == Some(false))
            .count();
        let with_issues = runs.iter().filter(|run| run.record.issues > 0).count();
        let calls: usize = runs.iter().map(|run| run.record.tool_calls).sum();
        let errors: usize = runs.iter().map(|run| run.record.tool_errors).sum();
        let _ = writeln!(
            report,
            "| {task} | {} | {passed_cell} | {crashed} | {reopen_failed} | {with_issues} | {:.1} | {:.1} |",
            runs.len(),
            calls as f64 / runs.len() as f64,
            errors as f64 / runs.len() as f64,
        );
    }
    let _ = writeln!(report);
}

fn recall_section(report: &mut String, outputs: &[AttemptOutput]) {
    let runs: Vec<&AttemptOutput> = outputs
        .iter()
        .filter(|output| output.record.recall.is_some())
        .collect();
    if runs.is_empty() {
        return;
    }
    let _ = writeln!(report, "## 记忆召回");
    let _ = writeln!(report);
    let _ = writeln!(
        report,
        "| 运行 | 存储 | 召回 | 对照 | 召回得分 | 对照得分 |"
    );
    let _ = writeln!(report, "| --- | --- | --- | --- | --- | --- |");
    for output in &runs {
        let recall = output.record.recall.as_ref().expect("filtered above");
        let control = match recall.control_state.as_str() {
            "graded" => score_cell(recall.control_score.as_ref()),
            "unavailable" => "不可用".to_owned(),
            "skipped" => "跳过".to_owned(),
            other => other.to_owned(),
        };
        let _ = writeln!(
            report,
            "| {} | {} | {} | {} | {} | {} |",
            output.record.dir,
            phase_cell(&recall.store),
            phase_cell(&recall.recall),
            phase_cell(&recall.control),
            score_cell(recall.recall_score.as_ref()),
            control,
        );
    }
    let _ = writeln!(report);
    let _ = writeln!(
        report,
        "判定只看召回得分；对照库不参与通过与否，`不可用` 与 `0/N` 是两回事。`timeout_s` 按存储、召回、对照三个会话分别计时。"
    );
    let _ = writeln!(report);
    for output in runs {
        let recall = output.record.recall.as_ref().expect("filtered above");
        let mut notes = Vec::new();
        if recall.store.outcome == "skipped" && !recall.recall_attempted {
            notes.push("已跳过：dry-agent 不调模型，也没有得分。".to_owned());
        } else if recall.store.outcome != "done" {
            notes.push(format!(
                "存储阶段 {}；召回{}。",
                phase_label(&recall.store.outcome),
                if recall.recall_attempted {
                    "仍已尝试"
                } else {
                    "未尝试"
                },
            ));
        }
        if let Some(score) = &recall.recall_score {
            if !score.submitted {
                notes.push("召回没有交出有效答卷。".to_owned());
            } else {
                let failed: Vec<String> = score
                    .items
                    .iter()
                    .filter(|item| item.status != "correct")
                    .map(|item| format!("`{}` {}", item.id, item.status))
                    .collect();
                if !failed.is_empty() {
                    notes.push(format!("召回未对：{}。", failed.join("、")));
                }
            }
        }
        let recall_full = recall
            .recall_score
            .as_ref()
            .is_some_and(|score| score.submitted && score.correct == score.total);
        let control_full = recall
            .control_score
            .as_ref()
            .is_some_and(|score| score.submitted && score.correct == score.total);
        if recall_full && control_full {
            notes.push("对照库也全对：题目可能暗示太多。".to_owned());
        }
        if recall.control_state == "unavailable" {
            match &recall.control_error {
                Some(error) => notes.push(format!("对照不可用：{error}")),
                None => notes.push("对照不可用。".to_owned()),
            }
        }
        if notes.is_empty() {
            continue;
        }
        let _ = writeln!(report, "### `{}`", output.record.dir);
        let _ = writeln!(report);
        for note in notes {
            let _ = writeln!(report, "- {note}");
        }
        let _ = writeln!(report);
    }
}

fn phase_cell(phase: &PhaseRecord) -> String {
    let label = phase_label(&phase.outcome);
    if phase.outcome == "skipped" {
        return label;
    }
    format!("{label} {}调用/{}错", phase.tool_calls, phase.tool_errors)
}

fn phase_label(outcome: &str) -> String {
    match outcome {
        "done" => "完成".to_owned(),
        "timeout" => "超时".to_owned(),
        "agent_error" => "出错".to_owned(),
        "setup_failed" => "未启动".to_owned(),
        "skipped" => "跳过".to_owned(),
        other => other.to_owned(),
    }
}

fn score_cell(score: Option<&RecallScore>) -> String {
    match score {
        None => "—".to_owned(),
        Some(score) if !score.submitted => "未交卷".to_owned(),
        Some(score) => format!("{}/{}", score.correct, score.total),
    }
}

fn anomaly_section(report: &mut String, anomalies: &[Anomaly]) {
    let _ = writeln!(report, "## 异常");
    let _ = writeln!(report);
    if anomalies.is_empty() {
        let _ = writeln!(
            report,
            "无：没有崩溃、重开失败、导出失败、issue 或起节点失败。"
        );
        let _ = writeln!(report);
        return;
    }
    for anomaly in anomalies {
        let _ = writeln!(report, "### `{}`", anomaly.dir);
        let _ = writeln!(report);
        for reason in &anomaly.reasons {
            let _ = writeln!(report, "- {reason}");
        }
        if anomaly.log_tail.trim().is_empty() {
            let _ = writeln!(report, "- node.log 为空或不存在");
        } else {
            let _ = writeln!(report, "- node.log 最后几行：");
            let _ = writeln!(report);
            let _ = writeln!(report, "```");
            let _ = writeln!(report, "{}", anomaly.log_tail.trim_end());
            let _ = writeln!(report, "```");
        }
        let _ = writeln!(report);
    }
}

fn friction_section(report: &mut String, outputs: &[AttemptOutput]) {
    let _ = writeln!(report, "## 摩擦");
    let _ = writeln!(report);
    let mut by_task: BTreeMap<&str, Vec<(&AttemptOutput, &crate::batch::CollectedNote)>> =
        BTreeMap::new();
    for output in outputs {
        for note in &output.notes {
            if note.kind == "friction" {
                by_task
                    .entry(output.record.task.as_str())
                    .or_default()
                    .push((output, note));
            }
        }
    }
    if by_task.is_empty() {
        let _ = writeln!(report, "这次没有记下摩擦。");
        let _ = writeln!(report);
        return;
    }
    for (task, notes) in &by_task {
        let _ = writeln!(report, "### {task}");
        let _ = writeln!(report);
        for (_, note) in notes {
            if note.entry.tags.is_empty() {
                let _ = writeln!(report, "- {}（{}）", note.entry.title, note.dir);
            } else {
                let tags = note.entry.tags.join(", ");
                let _ = writeln!(report, "- {}（{}，{}）", note.entry.title, tags, note.dir);
            }
            for line in note.entry.text.lines() {
                let _ = writeln!(report, "  {line}");
            }
        }
        let _ = writeln!(report);
    }
}

fn error_section(report: &mut String, outputs: &[AttemptOutput]) {
    let _ = writeln!(report, "## 重复报错");
    let _ = writeln!(report);
    let mut any = false;
    for output in outputs {
        if output.segments.is_empty() {
            continue;
        }
        any = true;
        let _ = writeln!(report, "### `{}`", output.record.dir);
        let _ = writeln!(report);
        for segment in &output.segments {
            let first: String = segment.first_error.chars().take(200).collect();
            let _ = writeln!(report, "- `{}` ×{}：{first}", segment.tool, segment.count,);
        }
        let _ = writeln!(report);
    }
    if !any {
        let _ = writeln!(report, "无：没有同一个工具连续失败两次以上的段。");
        let _ = writeln!(report);
    }
}

fn format_duration(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        return format!("{secs}s");
    }
    format!("{}m{}s", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::{AttemptOutput, BatchSummary, CollectedNote, ErrorSegment, NoteEntry};

    fn sample_output() -> AttemptOutput {
        AttemptOutput {
            record: crate::batch::RunRecord {
                task: "grades-basic".to_owned(),
                attempt: 1,
                dir: "grades-basic-1".to_owned(),
                outcome: "done".to_owned(),
                agent_error: None,
                checked: true,
                passed: false,
                failed: vec!["不及格名单不对".to_owned()],
                node_crashed: false,
                reopen_ok: Some(true),
                export_ok: Some(true),
                issues: 0,
                frictions: 1,
                turns: 5,
                tool_calls: 9,
                tool_errors: 3,
                repeated_errors: 1,
                input_tokens: 100,
                output_tokens: 50,
                duration_ms: 1000,
                recall: None,
            },
            notes: vec![CollectedNote {
                dir: "grades-basic-1".to_owned(),
                kind: "friction".to_owned(),
                entry: NoteEntry {
                    id: "note-1".to_owned(),
                    title: "报错看不懂".to_owned(),
                    tags: vec!["error".to_owned()],
                    text: "现象：x\n期望：y".to_owned(),
                },
            }],
            segments: vec![ErrorSegment {
                tool: "plugin".to_owned(),
                count: 3,
                first_error: "boom".to_owned(),
            }],
            lifecycle_log: None,
        }
    }

    fn sample_summary() -> BatchSummary {
        BatchSummary {
            commit: "abc123".to_owned(),
            dirty: "（干净）".to_owned(),
            model: Some("test-model".to_owned()),
            scenarios: vec!["grades-basic".to_owned()],
            out_dir: "runs/x".to_owned(),
            elapsed_ms: 65_000,
        }
    }

    #[test]
    fn sections_cover_anomalies_friction_and_repeats() {
        let outputs = vec![sample_output()];
        let anomalies = vec![Anomaly {
            dir: "grades-basic-1".to_owned(),
            reasons: vec!["node_crashed".to_owned()],
            log_tail: "last line".to_owned(),
        }];
        let text = render(&sample_summary(), &outputs, &anomalies);
        assert!(text.contains("## 各场景"));
        assert!(text.contains("| grades-basic | 1 | 0/1 |"));
        assert!(text.contains("## 异常"));
        assert!(text.contains("node_crashed"));
        assert!(text.contains("## 摩擦"));
        assert!(text.contains("报错看不懂"));
        assert!(text.contains("## 重复报错"));
        assert!(text.contains("`plugin` ×3：boom"));
    }

    #[test]
    fn empty_batch_renders_without_panic() {
        let text = render(&sample_summary(), &[], &[]);
        assert!(text.contains("运行数：0"));
        assert!(text.contains("无：没有崩溃"));
        assert!(text.contains("这次没有记下摩擦"));
        assert!(text.contains("无：没有同一个工具连续失败"));
    }

    #[test]
    fn unchecked_tasks_show_dash() {
        let mut output = sample_output();
        output.record.checked = false;
        let text = render(&sample_summary(), &[output], &[]);
        assert!(text.contains("| grades-basic | 1 | — |"));
    }

    fn phase(outcome: &str) -> PhaseRecord {
        PhaseRecord {
            outcome: outcome.to_owned(),
            error: None,
            turns: 1,
            tool_calls: 2,
            tool_errors: 0,
            input_tokens: 10,
            output_tokens: 5,
            duration_ms: 100,
        }
    }

    #[test]
    fn recall_section_separates_phases_and_control_state() {
        let mut output = sample_output();
        output.record.task = "memory-recall".to_owned();
        output.record.dir = "memory-recall-1".to_owned();
        output.record.recall = Some(crate::batch::RecallRecord {
            store: phase("done"),
            recall: phase("done"),
            control: phase("setup_failed"),
            recall_attempted: true,
            recall_score: Some(RecallScore {
                submitted: true,
                correct: 1,
                total: 2,
                items: vec![crate::recall::RecallItem {
                    id: "q2".to_owned(),
                    status: "incorrect".to_owned(),
                }],
                answers: None,
            }),
            control_state: "unavailable".to_owned(),
            control_score: None,
            control_error: Some("start control node: boom".to_owned()),
        });
        let text = render(&sample_summary(), &[output], &[]);
        assert!(text.contains("## 记忆召回"));
        assert!(text.contains("| memory-recall-1 | 完成 2调用/0错 |"));
        assert!(text.contains("| 1/2 | 不可用 |"));
        assert!(text.contains("`q2` incorrect"));
        assert!(text.contains("对照不可用：start control node: boom"));
    }
}
