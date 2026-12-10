use super::{Bytes, CancellationToken, HttpError, Response, fmt};

/// Body bytes from a validated range. Commit the range only after this stream
/// returns `Ok(None)`: earlier chunks do not prove the entire range arrived.
pub struct RangeStream {
    state: State,
    token: CancellationToken,
    expected: u64,
    received: u64,
}

enum State {
    Active(Response),
    Complete,
    Failed,
}

impl RangeStream {
    pub(crate) fn new(response: Response, expected: u64, token: CancellationToken) -> Self {
        Self {
            state: State::Active(response),
            token,
            expected,
            received: 0,
        }
    }

    pub async fn next_chunk(&mut self) -> Result<Option<Bytes>, HttpError> {
        let response = match &mut self.state {
            State::Active(response) => response,
            State::Complete => return Ok(None),
            State::Failed => return Err(HttpError::StreamFailed),
        };
        let result = tokio::select! {
            biased;
            _ = self.token.cancelled() => Err(HttpError::Cancelled),
            result = response.chunk() => result.map_err(HttpError::from),
        };
        match result {
            Ok(Some(bytes)) => {
                let length = bytes.len() as u64;
                if length > self.expected - self.received {
                    self.state = State::Failed;
                    return Err(HttpError::LongBody {
                        expected: self.expected,
                    });
                }
                self.received += length;
                Ok(Some(bytes))
            }
            Ok(None) if self.received == self.expected => {
                self.state = State::Complete;
                Ok(None)
            }
            Ok(None) => {
                self.state = State::Failed;
                Err(HttpError::ShortBody {
                    expected: self.expected,
                    received: self.received,
                })
            }
            Err(error) => {
                self.state = State::Failed;
                Err(error)
            }
        }
    }
}

impl fmt::Debug for RangeStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RangeStream")
            .field("expected", &self.expected)
            .field("received", &self.received)
            .finish_non_exhaustive()
    }
}
