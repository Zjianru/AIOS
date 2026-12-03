use super::thin_policy;

fn assert_missing_tool_rule(policy: &str) {
    for needle in [
        "names a specific tool, command, or approach",
        "report blocked on the first step",
        "do not substitute another tool",
        "do not simulate its output",
        "do not wait until the ready report",
    ] {
        assert!(
            policy.contains(needle),
            "thin_policy 缺关键句「{needle}」：{policy}"
        );
    }
}

#[test]
fn bash_off_policy_makes_a_missing_tool_a_first_step_blocked() {
    let policy = thin_policy(false, true, true);
    assert!(
        policy.contains("You cannot run shell commands"),
        "bash 关着的事实还在"
    );
    assert_missing_tool_rule(&policy);
}

#[test]
fn bash_on_policy_states_the_same_rule_for_other_missing_tools() {
    assert_missing_tool_rule(&thin_policy(true, true, true));
}

#[test]
fn thin_policy_states_the_task_directory_and_refusal_boundaries() {
    let policy = thin_policy(false, true, true);
    for needle in [
        "Work only inside this task's working directory and the paths its requirement names",
        "Do not read other software's configuration, the keychain, key files, or AIOS's own source",
        "When a tool refuses (no network, a blocked address, a missing capability)",
        "do not reach the same thing another way through a different protocol, port, local service, relay, or the user's browser",
    ] {
        assert!(
            policy.contains(needle),
            "thin_policy 缺关键句「{needle}」：{policy}"
        );
    }
}

#[test]
fn a_missing_tool_named_in_kind_note_is_also_a_first_step_blocked() {
    let policy = thin_policy(false, true, true);
    assert!(
        policy.contains("When the requirement, the DoD, or Kind's note names a specific tool"),
        "Kind 补充里点名的工具也算：{policy}"
    );
}

#[test]
fn thin_policy_tells_the_executor_not_to_investigate_aios_itself() {
    let policy = thin_policy(false, true, true);
    assert!(
        policy.contains("Do not investigate or read AIOS's own source"),
        "缺 D118 那句：{policy}"
    );
}
