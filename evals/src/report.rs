//! `report.md`: the human-readable batch summary, in Chinese.
//!
//! Pure rendering over finished attempts: header, one run × phase table,
//! per-run notes for failed items and phase errors, anomalies, friction notes
//! grouped by task, and repeated tool-error segments.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::batch::{AttemptOutput, BatchSummary, PhaseInfo, QuizScore};

/// One anomalous run: why it is listed plus the tail of its node log.
pub struct Anomaly {
    /// Run label, e.g. `memory-recall-2`.
    pub dir: String,
    /// Short reasons, e.g. `` `store` = timeout ``, `node_crashed`.
    pub reasons: Vec<String>,
    /// Last lines of the node log (may be empty when there is no log).
    pub log_tail: String,
}

pub fn render(summary: &BatchSummary, outputs: &[AttemptOutput], anomalies: &[Anomaly]) -> String {
    let mut report = String::new();
    header(&mut report, summary, outputs);
    run_table(&mut report, outputs);
    run_notes(&mut report, outputs);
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

/// Union of phase names, in first-seen order across runs.
fn phase_names(outputs: &[AttemptOutput]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for output in outputs {
        for phase in &output.record.phases {
            if !names.contains(&phase.name) {
                names.push(phase.name.clone());
            }
        }
    }
    names
}

fn run_table(report: &mut String, outputs: &[AttemptOutput]) {
    let names = phase_names(outputs);
    let _ = writeln!(report, "## 各阶段");
    let _ = writeln!(report);
    let _ = write!(report, "| 运行 |");
    for name in &names {
        let _ = write!(report, " {name} |");
    }
    let _ = writeln!(report, " 得分 |");
    let _ = write!(report, "| --- |");
    for _ in &names {
        let _ = write!(report, " --- |");
    }
    let _ = writeln!(report, " --- |");
    for output in outputs {
        let _ = write!(report, "| {} |", output.record.dir);
        for name in &names {
            let cell = output
                .record
                .phases
                .iter()
                .find(|phase| &phase.name == name)
                .map(phase_cell)
                .unwrap_or_else(|| "—".to_owned());
            let _ = write!(report, " {cell} |");
        }
        let _ = writeln!(report, " {} |", score_cell(&output.record.phases));
    }
    let _ = writeln!(report);
    let _ = writeln!(
        report,
        "判定只看非对照的评卷阶段：全部答对才算通过。`timeout_s` 按阶段分别计时；空库对照写在得分后的括号里，不参与通过与否。"
    );
    let _ = writeln!(report);
}

fn phase_cell(phase: &PhaseInfo) -> String {
    let label = phase_label(&phase.outcome);
    if phase.outcome == "skipped" {
        return label;
    }
    format!(
        "{label} {} {}调用/{}错",
        phase_time(phase.duration_ms),
        phase.tool_calls,
        phase.tool_errors
    )
}

/// Sub-second phases read better in milliseconds; anything else reuses the
/// batch duration format.
fn phase_time(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format_duration(ms)
    }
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

fn quiz_cell(score: &QuizScore) -> String {
    if score.score.submitted {
        format!("{}/{}", score.score.correct, score.score.total)
    } else {
        "未交卷".to_owned()
    }
}

/// Scores of the graded phases, joined when a run has more than one. A
/// control score sits beside its phase's score, never in the pass/fail part.
fn score_cell(phases: &[PhaseInfo]) -> String {
    let cells: Vec<String> = phases
        .iter()
        .filter_map(|phase| phase.score.as_ref())
        .map(quiz_cell)
        .collect();
    let control: Vec<String> = phases
        .iter()
        .filter_map(|phase| phase.control.as_ref())
        .map(quiz_cell)
        .collect();
    let mut cell = if cells.is_empty() {
        "—".to_owned()
    } else {
        cells.join("；")
    };
    if !control.is_empty() {
        let _ = write!(cell, "（对照 {}）", control.join("；"));
    }
    cell
}

/// Per-run notes: every non-correct item, every phase error, and control runs
/// that never produced a score.
fn run_notes(report: &mut String, outputs: &[AttemptOutput]) {
    for output in outputs {
        let record = &output.record;
        let mut notes = Vec::new();
        if record.outcome == "dry_agent" {
            notes.push("dry-agent：未调模型，所有阶段跳过，没有得分。".to_owned());
        }
        for phase in &record.phases {
            if phase.outcome != "skipped" {
                if let Some(error) = &phase.error {
                    notes.push(format!(
                        "`{}` {}：{error}",
                        phase.name,
                        phase_label(&phase.outcome)
                    ));
                }
            }
            if let Some(score) = &phase.score {
                if !score.score.submitted {
                    notes.push(format!("`{}` 没有交出有效答卷。", phase.name));
                } else {
                    let failed: Vec<String> = score
                        .score
                        .items
                        .iter()
                        .filter(|item| item.status != "correct")
                        .map(|item| format!("`{}` {}", item.id, item.status))
                        .collect();
                    if !failed.is_empty() {
                        notes.push(format!("`{}` 未对：{}。", phase.name, failed.join("、")));
                    }
                }
            }
        }
        for error in &output.control_errors {
            notes.push(format!("对照不可用：{error}"));
        }
        if notes.is_empty() {
            continue;
        }
        let _ = writeln!(report, "### `{}`", record.dir);
        let _ = writeln!(report);
        for note in notes {
            let _ = writeln!(report, "- {note}");
        }
        let _ = writeln!(report);
    }
}

fn anomaly_section(report: &mut String, anomalies: &[Anomaly]) {
    let _ = writeln!(report, "## 异常");
    let _ = writeln!(report);
    if anomalies.is_empty() {
        let _ = writeln!(report, "无：没有阶段失败、节点崩溃、对照失败或 issue。");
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
            let _ = writeln!(report, "- 节点日志为空或不存在");
        } else {
            let _ = writeln!(report, "- 节点日志最后几行：");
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
    use crate::batch::{
        AttemptOutput, BatchSummary, CollectedNote, ErrorSegment, NoteEntry, PhaseInfo, QuizScore,
        RunRecord,
    };
    use crate::recall::{RecallItem, RecallScore};

    fn phase(name: &str, access: &str) -> PhaseInfo {
        PhaseInfo {
            name: name.to_owned(),
            access: access.to_owned(),
            outcome: "done".to_owned(),
            error: None,
            turns: 1,
            tool_calls: 2,
            tool_errors: 0,
            input_tokens: 10,
            output_tokens: 5,
            duration_ms: 100,
            score: None,
            control: None,
        }
    }

    fn score(correct: usize, total: usize) -> QuizScore {
        QuizScore {
            quiz: "memory-recall".to_owned(),
            score: RecallScore {
                submitted: true,
                correct,
                total,
                items: Vec::new(),
                answers: None,
            },
        }
    }

    fn sample_output() -> AttemptOutput {
        let mut recall = phase("recall", "read");
        recall.score = Some(QuizScore {
            quiz: "memory-recall".to_owned(),
            score: RecallScore {
                submitted: true,
                correct: 1,
                total: 2,
                items: vec![
                    RecallItem {
                        id: "q1".to_owned(),
                        status: "correct".to_owned(),
                    },
                    RecallItem {
                        id: "q2".to_owned(),
                        status: "incorrect".to_owned(),
                    },
                ],
                answers: None,
            },
        });
        recall.control = Some(score(0, 2));
        AttemptOutput {
            record: RunRecord {
                task: "memory-recall".to_owned(),
                attempt: 1,
                dir: "memory-recall-1".to_owned(),
                outcome: "done".to_owned(),
                agent_error: None,
                checked: true,
                passed: false,
                failed: vec!["recall/q2: incorrect".to_owned()],
                issues: 0,
                frictions: 1,
                turns: 2,
                tool_calls: 4,
                tool_errors: 0,
                repeated_errors: 1,
                input_tokens: 20,
                output_tokens: 10,
                duration_ms: 1000,
                node_crashed: false,
                phases: vec![phase("store", "write"), recall],
            },
            notes: vec![CollectedNote {
                dir: "memory-recall-1".to_owned(),
                kind: "friction".to_owned(),
                entry: NoteEntry {
                    title: "报错看不懂".to_owned(),
                    tags: vec!["error".to_owned()],
                    text: "现象：x\n期望：y".to_owned(),
                },
            }],
            segments: vec![ErrorSegment {
                tool: "store/plugin".to_owned(),
                count: 3,
                first_error: "boom".to_owned(),
            }],
            lifecycle_log: None,
            control_errors: Vec::new(),
        }
    }

    fn sample_summary() -> BatchSummary {
        BatchSummary {
            commit: "abc123".to_owned(),
            dirty: "（干净）".to_owned(),
            model: Some("test-model".to_owned()),
            scenarios: vec!["memory-recall".to_owned()],
            out_dir: "runs/x".to_owned(),
            elapsed_ms: 65_000,
        }
    }

    #[test]
    fn table_lists_every_phase_and_the_score() {
        let text = render(&sample_summary(), &[sample_output()], &[]);
        assert!(text.contains("## 各阶段"));
        assert!(text.contains("| 运行 | store | recall | 得分 |"));
        assert!(text.contains(
            "| memory-recall-1 | 完成 100ms 2调用/0错 | 完成 100ms 2调用/0错 | 1/2（对照 0/2） |"
        ));
        assert!(!text.contains("重开失败"));
        assert!(!text.contains("导出失败"));
        assert!(!text.contains("## 记忆召回"));
    }

    #[test]
    fn notes_cover_failed_items_control_and_phase_errors() {
        let mut output = sample_output();
        output.record.phases[0].outcome = "timeout".to_owned();
        output.record.phases[0].error = Some("run timed out after 1s (timeout_s)".to_owned());
        let text = render(&sample_summary(), &[output], &[]);
        assert!(text.contains("`q2` incorrect"));
        assert!(text.contains("| 1/2（对照 0/2） |"));
        assert!(text.contains("`store` 超时：run timed out after 1s (timeout_s)"));
        assert!(text.contains("| 超时 100ms 2调用/0错 |"));
    }

    #[test]
    fn dry_agent_note_is_explicit() {
        let mut output = sample_output();
        output.record.outcome = "dry_agent".to_owned();
        for phase in &mut output.record.phases {
            phase.outcome = "skipped".to_owned();
            phase.score = None;
            phase.control = None;
        }
        let text = render(&sample_summary(), &[output], &[]);
        assert!(text.contains("dry-agent：未调模型，所有阶段跳过，没有得分。"));
        assert!(text.contains("| memory-recall-1 | 跳过 | 跳过 | — |"));
    }

    #[test]
    fn sections_cover_anomalies_friction_and_repeats() {
        let anomalies = vec![Anomaly {
            dir: "memory-recall-1".to_owned(),
            reasons: vec!["`store` = timeout".to_owned(), "node_crashed".to_owned()],
            log_tail: "last line".to_owned(),
        }];
        let text = render(&sample_summary(), &[sample_output()], &anomalies);
        assert!(text.contains("## 异常"));
        assert!(text.contains("node_crashed"));
        assert!(text.contains("last line"));
        assert!(text.contains("## 摩擦"));
        assert!(text.contains("报错看不懂"));
        assert!(text.contains("## 重复报错"));
        assert!(text.contains("`store/plugin` ×3：boom"));
    }

    #[test]
    fn empty_batch_renders_without_panic() {
        let text = render(&sample_summary(), &[], &[]);
        assert!(text.contains("运行数：0"));
        assert!(text.contains("| 运行 | 得分 |"));
        assert!(text.contains("无：没有阶段失败"));
        assert!(text.contains("这次没有记下摩擦"));
        assert!(text.contains("无：没有同一个工具连续失败"));
    }
}
