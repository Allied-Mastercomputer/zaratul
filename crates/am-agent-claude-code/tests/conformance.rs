//! The program passes the cases every way of running a turn passes.

mod replay;

use std::sync::Arc;

use am_agent_loop::{Approvals, ToolHost, TurnRunner};
use am_backend_proto::Cancel;
use am_backend_testkit::{assert_runner_conforms, RunnerCase, RunnerFixture};
use replay::{agent, Local, Replays};

struct Recorded;

impl RunnerFixture for Recorded {
    fn runner(
        &self,
        case: RunnerCase,
        tools: Arc<dyn ToolHost>,
        approvals: Arc<dyn Approvals>,
        cancel: &Cancel,
    ) -> Box<dyn TurnRunner> {
        let run = match case {
            RunnerCase::Say => "plain",
            RunnerCase::Read => "tool",
            RunnerCase::ReadTwo => "parallel",
            RunnerCase::Write => "refused",
            RunnerCase::Endless => "stop_text",
        };
        let server = Local::default();
        let runs = Replays::new(&[run], &server, cancel);
        Box::new(agent(&format!("conformance-{run}"), &runs, &server, tools, approvals))
    }
}

#[test]
fn the_program_conforms() {
    assert_runner_conforms(&Recorded);
}
