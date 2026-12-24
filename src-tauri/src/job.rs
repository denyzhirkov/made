//! Работа из дочерних процессов, которую можно прервать из другого потока.

use std::{
    io,
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{Mutex, MutexGuard},
};

#[derive(Default)]
pub struct Job {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    stopped: bool,
    child: Option<Child>,
}

impl Job {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Отдаёт вход, если просили `Stdio::piped()`, и вывод. После `stop` новый процесс уже не запустится.
    pub fn spawn(
        &self,
        command: &mut Command,
        input: impl Into<Stdio>,
    ) -> io::Result<(Option<ChildStdin>, ChildStdout)> {
        let mut state = self.lock();
        if state.stopped {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let mut child = command.stdin(input).stdout(Stdio::piped()).spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        state.child = Some(child);
        stdout
            .map(|stdout| (stdin, stdout))
            .ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    /// `drained`: вывод дочитан до конца, и процесс вот-вот завершится сам. Иначе он может
    /// ещё долго работать, поэтому сначала его завершают.
    pub fn wait(&self, drained: bool) -> io::Result<ExitStatus> {
        match self.lock().child.take() {
            Some(mut child) => {
                if !drained {
                    let _ = child.kill();
                }
                child.wait()
            }
            None => Err(io::ErrorKind::NotFound.into()),
        }
    }

    pub fn stop(&self) {
        let mut state = self.lock();
        state.stopped = true;
        if let Some(child) = &mut state.child {
            let _ = child.kill();
        }
    }

    pub fn stopped(&self) -> bool {
        self.lock().stopped
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    #[test]
    fn unread_process_is_not_waited_for() {
        let job = Job::default();
        let started = std::time::Instant::now();
        let mut sleep = Command::new("/bin/sleep");
        let _output = job.spawn(sleep.arg("30"), Stdio::null()).unwrap();
        assert!(!job.wait(false).unwrap().success());
        assert!(started.elapsed().as_secs() < 10 && !job.stopped());
    }

    #[test]
    fn stop_kills_the_process_and_forbids_the_next_one() {
        let job = Job::default();
        let mut sleep = Command::new("/bin/sleep");
        let (_, mut stdout) = job.spawn(sleep.arg("30"), Stdio::null()).unwrap();
        job.stop();
        stdout.read_to_end(&mut Vec::new()).unwrap();
        assert!(!job.wait(true).unwrap().success());
        assert!(job.stopped() && job.spawn(&mut sleep, Stdio::null()).is_err());
    }
}
