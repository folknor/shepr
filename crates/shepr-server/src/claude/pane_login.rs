//! Runs inside the bounded report probe. Claude strips the OAuth variable
//! from its status command. Only the exec environment of the owning Claude
//! supplies a generation. Never put it in report evidence that can be logged.
use shepr_agent::Agent;
use shepr_core::env::{ConfigRoot, EnvVar};
use shepr_detect::pane_owner::Peer;
use shepr_mux::pane::ReportEvidence;
use shepr_platform::{ProcessInstance, read_allowlisted_environ};
use shepr_usage::Generation;

const LOGIN: &[&[u8]] = &[
    EnvVar::ClaudeOauthToken.name().as_bytes(),
    b"CLAUDE_PID",
    ConfigRoot::Claude.names()[0],
    ConfigRoot::Claude.names()[1],
    b"CLAUDE_CODE_SESSION_KIND",
    b"HRAFNAR_WORKER_RUN",
    b"CLAUDE_JOB_DIR",
    EnvVar::AnthropicApiKey.name().as_bytes(),
    b"ANTHROPIC_AUTH_TOKEN",
    b"ANTHROPIC_BASE_URL",
    b"ANTHROPIC_UNIX_SOCKET",
    b"CLAUDE_CODE_USE_BEDROCK",
    b"CLAUDE_CODE_USE_VERTEX",
    b"CLAUDE_CODE_USE_FOUNDRY",
    b"CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    b"CLAUDE_CODE_SESSION_ACCESS_TOKEN",
    b"CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
];

fn matching_login(
    owner: &[Option<Vec<u8>>],
    peer: &[Option<Vec<u8>>],
    pid: u32,
    directory: &std::path::Path,
) -> Option<Generation> {
    for env in [owner, peer] {
        let [_, _, config, home, kind, conflicts @ ..] = env else {
            return None;
        };
        let resolved = ConfigRoot::Claude
            .resolve(config.as_deref(), home.as_deref())
            .ok()??;
        if matches!(kind.as_deref(), Some(b"bg" | b"daemon" | b"daemon-worker"))
            || conflicts.iter().flatten().any(|v| !v.is_empty())
            || resolved != directory
        {
            return None;
        }
    }
    let token = owner[0].as_deref()?;
    if token.is_empty()
        || peer[1].as_deref()? != pid.to_string().as_bytes()
        || peer[0].as_deref().is_some_and(|v| v != token)
    {
        return None;
    }
    Some(Generation::external_claude(token))
}

pub(crate) fn pane_login(proof: &ReportEvidence, peer: ProcessInstance) -> Option<Generation> {
    let Peer::Sole(agent) = proof.peer else {
        return None;
    };
    if agent.agent != Agent::Claude || proof.observation.owner != Some(agent) {
        return None;
    }
    let process = agent.process;
    let owner = read_allowlisted_environ(process, LOGIN).ok()?;
    let reporter = read_allowlisted_environ(peer, LOGIN).ok()?;
    let directory = super::directory().ok()??;
    let login = matching_login(&owner, &reporter, process.pid.get(), &directory)?;
    let fresh = shepr_platform::process_facts(process.pid)?;
    (fresh.instance == process
        && shepr_detect::identify_agent_process(&fresh) == Some(Agent::Claude))
    .then_some(login)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_owner_login_counts_even_when_the_peer_is_scrubbed() {
        let mut owner = vec![None; LOGIN.len()];
        owner[0] = Some(b"fixture".to_vec());
        owner[3] = Some(b"/home/test".to_vec());
        let mut peer = owner.clone();
        peer[0] = None;
        peer[1] = Some(b"77".to_vec());
        let check = |a: &[Option<Vec<u8>>], b: &[Option<Vec<u8>>]| {
            matching_login(a, b, 77, std::path::Path::new("/home/test/.claude"))
        };
        assert_eq!(
            check(&owner, &peer),
            Some(Generation::external_claude(b"fixture"))
        );
        for index in 0..LOGIN.len() {
            let mut changed = peer.clone();
            changed[index] = Some(if index == 4 {
                b"bg".to_vec()
            } else {
                b"other".to_vec()
            });
            assert!(check(&owner, &changed).is_none());
            if index >= 4 {
                changed[0] = owner[0].clone();
                assert!(check(&changed, &peer).is_none());
            }
        }
        for value in [
            b"".as_slice(),
            b"relative",
            b"/home/test/.claude ",
            b"~/other",
        ] {
            peer[2] = Some(value.to_vec());
            assert!(check(&owner, &peer).is_none());
        }
        peer[2] = Some(b"~/.claude".to_vec());
        assert!(check(&owner, &peer).is_some());
        owner[0] = None;
        assert!(check(&owner, &peer).is_none());
    }
}
