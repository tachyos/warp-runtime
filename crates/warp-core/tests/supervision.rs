use warp_core::{NodeAgent, provider::supervision::*};
fn pulse() -> Heartbeat {
    Heartbeat {
        environment: 4,
        sequence: 1,
        expires_ms: 110,
        processes: vec![
            Process {
                instance: None,
                epoch: 101,
                cards: vec![],
                state: State::Running,
            },
            Process {
                instance: Some("g1".to_owned()),
                epoch: 72,
                cards: vec![0, 1],
                state: State::Running,
            },
        ],
    }
}

#[test]
fn expiry_and_terminal_processes_are_sticky() {
    let mut agent = NodeAgent::new("gpu-01", 4).enroll(2).unwrap();
    let mut v = pulse();
    agent.observe("gpu-01", 2, 10, v.clone(), 12).unwrap();
    agent.observe("gpu-01", 2, 10, v.clone(), 13).unwrap();
    v.sequence = 2;
    v.processes[0].state = State::Lost;
    agent.observe("gpu-01", 2, 21, v.clone(), 21).unwrap();
    assert_eq!(
        agent
            .current(24)
            .unwrap()
            .unwrap()
            .process(Some("g1"))
            .unwrap()
            .state,
        State::Running
    );
    v.sequence = 3;
    v.processes[0].state = State::Running;
    assert_eq!(
        agent.observe("gpu-01", 2, 35, v.clone(), 35),
        Err(Reject::Transition)
    );
    assert_eq!(agent.current(110), Err(Reject::Expired));
    v.expires_ms = 200;
    assert_eq!(
        agent.observe("gpu-01", 2, 111, v, 111),
        Err(Reject::Expired)
    );
}

#[test]
fn no_coalesced_card_or_node_epoch() {
    let mut a = NodeAgent::new("gpu-01", 4).enroll(7).unwrap();
    assert_eq!(
        a.observe("gpu-02", 7, 10, pulse(), 10),
        Err(Reject::Identity)
    );
    assert_eq!(
        a.observe("gpu-01", 8, 10, pulse(), 10),
        Err(Reject::Identity)
    );
    let mut v = pulse();
    v.processes.push(Process {
        instance: Some("g2".to_owned()),
        epoch: 35,
        cards: vec![1],
        state: State::Running,
    });
    assert_eq!(a.observe("gpu-01", 7, 10, v, 10), Err(Reject::Conflict));
    a.observe("gpu-01", 7, 10, pulse(), 10).unwrap();
    let mut v = pulse();
    v.expires_ms = 1000;
    assert_eq!(
        a.observe("gpu-01", 7, 11, v.clone(), 12),
        Err(Reject::Clock)
    );
    v.sequence = 2;
    v.environment = 5;
    assert_eq!(a.observe("gpu-01", 7, 14, v, 15), Err(Reject::Identity));
}
