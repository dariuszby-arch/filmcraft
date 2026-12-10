//! Linux FFmpeg input: render on the export worker while a writer sends the preceding frame.
//! A rendezvous admits at most two host frames, with the original single GPU compositor.

use std::ops::Range;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::{ExportError, Progress, Result, Stage};

#[derive(Debug, Default)]
pub(super) struct Summary {
    pub frames: u64,
    pub render: Duration,
    pub pipe: Duration,
    pub waiting_for_frame: Duration,
    pub backpressure: Duration,
}

/// Must run before the scope joins its writer: closing/killing FFmpeg wakes a blocked pipe on
/// cancellation, source error or panic. On success the writer closes stdin normally.
struct AbortOnDrop<F: FnMut()>(Option<F>);

impl<F: FnMut()> AbortOnDrop<F> {
    fn abort(&mut self) {
        if let Some(mut action) = self.0.take() {
            action();
        }
    }
}

impl<F: FnMut()> Drop for AbortOnDrop<F> {
    fn drop(&mut self) {
        self.abort();
    }
}

enum ProducerError {
    Render(ExportError),
    WriterStopped,
}

pub(super) fn run(
    range: Range<i64>,
    progress: &Progress,
    label: &str,
    mut render: impl FnMut(i64) -> Result<Vec<u8>>,
    mut write: impl FnMut(&[u8]) -> Result<()> + Send,
    abort: impl FnMut(),
) -> Result<Summary> {
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(0);
        let writer = scope.spawn(move || {
            let mut stats = Summary::default();
            let mut last_status = Instant::now();
            loop {
                let asked = Instant::now();
                let frame = rx.recv();
                let waited = asked.elapsed();
                stats.waiting_for_frame += waited;
                crate::note_stage(Stage::Wait, waited);
                let Ok(frame) = frame else { break };
                if progress.cancel.load(Ordering::Relaxed) {
                    return Err(ExportError::Cancelled);
                }
                let start = Instant::now();
                crate::timed(Stage::Encode, || write(&frame))?;
                stats.pipe += start.elapsed();
                stats.frames += 1;
                progress.done.fetch_add(1, Ordering::Relaxed);
                if last_status.elapsed() >= Duration::from_secs(1) {
                    progress.set_status(format!(
                        "{label}: {} frames; pipe {:.2}s; waiting for rendered frames {:.2}s",
                        stats.frames,
                        stats.pipe.as_secs_f64(),
                        stats.waiting_for_frame.as_secs_f64()
                    ));
                    last_status = Instant::now();
                }
            }
            Ok(stats)
        });
        let mut abort = AbortOnDrop(Some(abort));
        let mut rendering = Duration::ZERO;
        let mut backpressure = Duration::ZERO;
        let produced = (|| {
            for f in range {
                if progress.cancel.load(Ordering::Relaxed) {
                    return Err(ProducerError::Render(ExportError::Cancelled));
                }
                let start = Instant::now();
                let frame = render(f).map_err(ProducerError::Render)?;
                rendering += start.elapsed();
                let start = Instant::now();
                tx.send(frame).map_err(|_| ProducerError::WriterStopped)?;
                backpressure += start.elapsed();
            }
            Ok(())
        })();
        drop(tx);
        if produced.is_err() {
            abort.abort();
        }
        let written = writer.join().map_err(|_| ExportError::Encode("FFmpeg input writer panicked".into()))?;
        // Even a writer error has joined now; the caller's ChildGuard remains responsible for
        // the failed process. A successful writer has dropped stdin before FFmpeg is waited on.
        abort.0 = None;
        match (produced, written) {
            (Err(ProducerError::Render(error)), _) => Err(error),
            (_, Err(error)) => Err(error),
            (Err(ProducerError::WriterStopped), Ok(_)) => Err(ExportError::Encode("FFmpeg input writer stopped".into())),
            (Ok(()), Ok(mut stats)) => {
                stats.render = rendering;
                stats.backpressure = backpressure;
                Ok(stats)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_frame_can_render_while_the_previous_frame_is_written_in_order() {
        let (rendered, next) = mpsc::channel();
        let mut bytes = Vec::new();
        let output = &mut bytes;
        let progress = Progress::default();
        let stats = run(
            0..5,
            &progress,
            "test",
            |f| {
                if f == 1 {
                    rendered.send(()).unwrap();
                }
                Ok(vec![f as u8; 3])
            },
            move |frame| {
                if output.is_empty() {
                    next.recv_timeout(Duration::from_secs(3)).map_err(|_| ExportError::Io("next frame did not render during write".into()))?;
                }
                output.extend_from_slice(frame);
                Ok(())
            },
            || {},
        )
        .unwrap();
        assert_eq!(bytes, (0..5).flat_map(|f| [f; 3]).collect::<Vec<_>>());
        assert_eq!(stats.frames, progress.done.load(Ordering::Relaxed));
    }

    #[test]
    fn writer_error_unblocks_the_producer_and_preserves_the_encoder_error() {
        let mut rendered = 0;
        let error = run(
            0..100,
            &Progress::default(),
            "test",
            |_| {
                rendered += 1;
                Ok(vec![0])
            },
            |_| Err(ExportError::Encode("FFmpeg input pipe: device lost".into())),
            || {},
        )
        .unwrap_err();
        assert!(error.to_string().contains("device lost"));
        assert!(rendered < 100);
    }

    #[test]
    fn source_error_aborts_before_joining_a_blocked_writer() {
        let (kill, killed) = mpsc::channel();
        let error = run(
            0..10,
            &Progress::default(),
            "test",
            |f| if f == 0 { Ok(vec![0]) } else { Err(ExportError::Io("source missing".into())) },
            move |_| {
                killed.recv_timeout(Duration::from_secs(3)).unwrap();
                Err(ExportError::Encode("pipe closed".into()))
            },
            || {
                kill.send(()).unwrap();
            },
        )
        .unwrap_err();
        assert!(matches!(error, ExportError::Io(_)));
    }

    #[test]
    fn cancellation_and_empty_ranges_do_not_send_extra_frames() {
        let progress = Progress::default();
        let error = run(
            0..10,
            &progress,
            "test",
            |_| {
                progress.cancel.store(true, Ordering::Relaxed);
                Ok(vec![0])
            },
            |_| panic!("cancelled frame must not be written"),
            || {},
        )
        .unwrap_err();
        assert!(matches!(error, ExportError::Cancelled));
        let empty = run(0..0, &Progress::default(), "test", |_| panic!("empty"), |_| panic!("empty"), || {}).unwrap();
        assert_eq!(empty.frames, 0);
    }
}
