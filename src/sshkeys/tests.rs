use super::*;

#[test]
fn splits_addresses() {
    assert_eq!(split_host("dev"), ("dev".into(), None));
    assert_eq!(split_host(" dev:2222 "), ("dev".into(), Some(2222)));
    assert_eq!(split_host("[fe80::1]:22"), ("fe80::1".into(), Some(22)));
    assert_eq!(split_host("fe80::1"), ("fe80::1".into(), None));
}

#[test]
fn finds_the_ssh_server() {
    let find = |ssh: &str| ssh_address(&Profile { host: "dev:3390".into(), ssh_host: ssh.into(), ..Default::default() });
    assert_eq!(find(""), ("dev".into(), None));
    assert_eq!(find("2222"), ("dev".into(), Some(2222)));
    assert_eq!(find(":2222"), ("dev".into(), Some(2222)));
    assert_eq!(find("box"), ("box".into(), None));
    assert_eq!(find("box:2222"), ("box".into(), Some(2222)));
    assert_eq!(find("192.0.2.1"), ("192.0.2.1".into(), None));
    assert_eq!(find("fe80::1"), ("fe80::1".into(), None));
}

#[test]
fn picks_the_account() {
    let config = "host dev\nuser me\nhostname 192.0.2.1\nport 22\n";
    let pick = |p: &Profile, config: &str| {
        let (host, port) = ssh_address(p);
        let t = target_from(p, host, port, config, "me");
        (t.user, t.account)
    };
    let mut p = Profile { host: "dev".into(), username: "rdp".into(), ..Default::default() };
    assert_eq!(pick(&p, config), (Some("rdp".into()), "rdp@192.0.2.1".into()));
    p.desktop_user = "desk".into();
    assert_eq!(pick(&p, config), (Some("desk".into()), "desk@192.0.2.1".into()));
    // The SSH config knows better, and its name for the host key shows.
    assert_eq!(pick(&p, "user git\nhostname 192.0.2.1\nhostkeyalias box\n"), (None, "git@box".into()));
    // An address of its own, without a user, is left to ssh.
    p.ssh_host = "2222".into();
    assert_eq!(pick(&p, config), (Some("desk".into()), "desk@192.0.2.1".into()));
    p.ssh_host = "box".into();
    assert_eq!(pick(&p, config), (None, "me@192.0.2.1".into()));
    p.ssh_user = "ssh".into();
    assert_eq!(pick(&p, config), (Some("ssh".into()), "ssh@192.0.2.1".into()));
}

#[test]
fn gives_the_password_to_its_account_only() {
    let account = "me@192.0.2.1";
    for password in ["me@192.0.2.1's password: ", "(me@192.0.2.1) Password: ", "(me@192.0.2.1) password:"] {
        assert_eq!(classify(password, account), Prompt::Password, "{password}");
    }
    for other in [
        "me@jump's password: ",
        "me@192.0.2.10's password: ",
        "(me@192.0.2.1) Verification code: ",
        "(me@192.0.2.1) Password for me@bank: ",
        "Enter passphrase for key '/home/me/.ssh/id_ed25519': ",
        "",
    ] {
        assert_eq!(classify(other, account), Prompt::Other, "{other}");
    }
    let key = "The authenticity of host 'x' can't be established.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";
    assert_eq!(classify(key, account), Prompt::HostKey);
}

#[test]
fn the_script_fits_in_single_quotes() {
    assert!(!REMOTE.contains('\''));
    // Fish reads these inside single quotes.
    assert!(!REMOTE.contains("\\\\"));
}

/// Runs the remote script with a home of its own, as ssh would.
fn run_script(home: &Path, agent: &Path, answers: &str) -> String {
    use std::io::Write;
    let mut child = Command::new("sh")
        .args(["-c", REMOTE])
        .env("HOME", home)
        .env("SSH_AUTH_SOCK", agent)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(answers.as_bytes());
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

#[test]
fn sets_up_the_account_once_and_tidies_up() {
    use std::os::unix::fs::PermissionsExt;
    let home = std::env::temp_dir().join(format!("plainrdp-home-{}", glib::uuid_string_random()));
    let ssh = home.join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    let agent = home.join("agent");
    let _listener = std::os::unix::net::UnixListener::bind(&agent).unwrap();
    // A config kept elsewhere, as dotfiles are.
    let real = home.join("dotfiles-config");
    std::fs::write(&real, "Host a\n    User b").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
    std::os::unix::fs::symlink(&real, ssh.join("config")).unwrap();

    assert_eq!(run_script(&home, &home.join("none"), ""), "plainrdp:no-agent\n");
    assert_eq!(run_script(&home, &agent, "no\n"), "plainrdp:setup\nplainrdp:declined\n");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "Host a\n    User b");
    assert!(!ssh.join("plainrdp.conf").exists());

    assert_eq!(run_script(&home, &agent, "yes\n"), "plainrdp:setup\nplainrdp:ready\n");
    let config = "Include ~/.ssh/plainrdp.conf\n\nHost a\n    User b";
    assert_eq!(std::fs::read_to_string(&real).unwrap(), config);
    assert!(ssh.join("config").is_symlink());
    assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o640);
    let ours = std::fs::read_to_string(ssh.join("plainrdp.conf")).unwrap();
    assert!(ours.contains("\nMatch user git exec \"test -S ~/.ssh/plainrdp-agent.sock\"\n    IdentityAgent"), "{ours}");

    // Set up already: no question, and nothing added again.
    assert_eq!(run_script(&home, &agent, ""), "plainrdp:ready\n");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), config);
    let mut left: Vec<_> = ssh.read_dir().unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    assert_eq!(left, ["config", "plainrdp.conf"]);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn explains_failures() {
    let e = |s: &str| explain(s, "me@dev");
    assert!(e("ssh: connect to host dev port 22: Connection refused").contains("isn't running an SSH server"));
    assert!(e("me@dev: Permission denied (publickey,password).").contains("sign in to me@dev"));
    assert!(e("@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.").contains("ssh-keygen -R dev"));
    assert_eq!(e("something\nodd\n\n"), "SSH: odd");
}

/// Against a real SSH server, set up by `tools/test-ssh-keys.sh`.
#[test]
#[ignore = "needs an SSH server: run tools/test-ssh-keys.sh"]
fn shares_keys_over_ssh() {
    let var = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let (agent, home) = (var("TEST_AGENT"), var("TEST_HOME"));
    let sockets = || {
        let mut names: Vec<_> = runtime_dir().read_dir().into_iter().flatten().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let before = sockets();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let share = |link: &Link, passphrase: &'static str| {
        let p = Profile { host: "plainrdp-test:3389".into(), ..Default::default() };
        let asked: Rc<RefCell<Vec<&str>>> = Rc::default();
        let ask: Ask = {
            let asked = asked.clone();
            Rc::new(move |question| {
                let (name, answer) = match question {
                    Question::HostKey(said) => {
                        assert!(said.contains("SHA256:"), "{said}");
                        ("host key", Answer::Yes)
                    }
                    Question::Setup => ("setup", Answer::Yes),
                    Question::Password => ("password", Answer::No),
                    Question::Other(prompt) => {
                        assert!(prompt.contains("passphrase"), "{prompt}");
                        ("other", Answer::Text(passphrase.into()))
                    }
                };
                asked.borrow_mut().push(name);
                Box::pin(std::future::ready(answer))
            })
        };
        let used: gate::Used = {
            let asked = asked.clone();
            Rc::new(move |key, purpose| {
                assert_eq!((key.name.as_str(), purpose), ("git key", gate::Purpose::Signature("test".into())));
                asked.borrow_mut().push("used");
            })
        };
        let handle = link.handle();
        let ready = Rc::new(Cell::new(false));
        let is_ready = ready.clone();
        let target = target(&p).unwrap();
        let running = context.spawn_local(async move {
            let result = handle.run(target, agents(), ask, used, move |_| is_ready.set(true)).await;
            eprintln!("the link ended: {result:?}");
            result
        });
        (asked, ready, running)
    };
    // One that isn't there, and one twice, change nothing.
    fn agents() -> Vec<PathBuf> {
        let agent = PathBuf::from(std::env::var_os("TEST_AGENT").unwrap());
        vec![agent.clone(), agent.with_extension("gone"), agent]
    }
    let wait = |done: &dyn Fn() -> bool| {
        let started = std::time::Instant::now();
        while !done() && started.elapsed() < Duration::from_secs(15) {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        done()
    };
    let shared = home.join(".ssh/plainrdp-agent.sock");
    // The gate answers on this thread, so what asks it runs on another.
    let run = |mut command: Command, socket: &Path| {
        command.env("SSH_AUTH_SOCK", socket).stdin(Stdio::null());
        let running = std::thread::spawn(move || command.output().unwrap());
        assert!(wait(&|| running.is_finished()));
        running.join().unwrap()
    };
    let ssh_add = |option: &str, socket: &Path| {
        let mut c = Command::new("ssh-add");
        c.arg(option);
        run(c, socket)
    };
    let keys = |socket: &Path| ssh_add("-l", socket).stdout;
    let sign = |socket: &Path| {
        let file = home.join("signed");
        std::fs::write(&file, "text").unwrap();
        let _ = std::fs::remove_file(home.join("signed.sig"));
        let mut c = Command::new("ssh-keygen");
        c.args(["-Y", "sign", "-n", "test", "-f"]).arg(var("TEST_GIT_KEY")).arg(file);
        run(c, socket).status.success()
    };

    for (round, questions) in [&["host key", "other", "setup"][..], &["other"][..]].into_iter().enumerate() {
        let link = Link::default();
        let (asked, ready, _running) = share(&link, "secret");
        assert!(wait(&|| ready.get()), "round {round}: {:?}", asked.borrow());
        assert_eq!(*asked.borrow(), questions);
        // The key is there through the fixed path, and Git is told of it.
        let there = keys(&shared);
        assert!(String::from_utf8_lossy(&there).contains("git key"));
        assert_eq!(there, keys(&agent));
        let config = |user: &str| {
            let conf = home.join(".ssh/plainrdp.conf");
            let out = Command::new("ssh").env("HOME", &home).arg("-F").arg(conf).args(["-G", "-l", user, "example.invalid"]).output();
            String::from_utf8(out.unwrap().stdout).unwrap().contains("plainrdp-agent.sock")
        };
        assert!(config("git") && !config("me"));
        // Each use is reported, and it can't be removed.
        assert!(sign(&shared));
        assert!(sign(&shared));
        assert_eq!(asked.borrow()[questions.len()..], ["used", "used"]);
        assert!(!ssh_add("-D", &shared).status.success());
        assert_eq!(there, keys(&agent));
        drop(link);
        assert!(wait(&|| !shared.is_symlink()), "still shared after round {round}");
        assert!(!config("git"));
    }

    let link = Link::default();
    let (_, ready, running) = share(&link, "wrong");
    let error = context.block_on(running).unwrap().unwrap_err();
    assert!(!ready.get());
    assert!(error.contains("sign in to"), "{error}");
    // No socket is left behind.
    let after = sockets();
    assert_eq!(after, before);
}
