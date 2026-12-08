use super::*;
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::test]
async fn cancel_and_drop_kill_the_unix_group_including_the_pipe_holder() {
    for explicit in [true, false] {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 8 & echo $!; wait"])
            .stdout(Stdio::piped());
        let mut runner = RunnerChild::spawn(&mut command).await.unwrap();
        let leader = runner.tree.child().id().unwrap() as libc::pid_t;
        let mut pipe = BufReader::new(runner.tree.child_mut().stdout.take().unwrap());
        let mut line = String::new();
        pipe.read_line(&mut line).await.unwrap();
        let descendant: libc::pid_t = line.trim().parse().unwrap();
        assert_eq!(unsafe { libc::getpgid(descendant) }, leader);
        if explicit {
            runner.kill_and_wait().await.unwrap();
        }
        drop(runner);
        let bytes = tokio::time::timeout(Duration::from_secs(2), pipe.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bytes, 0);
    }
}
