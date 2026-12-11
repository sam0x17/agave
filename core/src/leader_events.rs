//! Local leader observations on `leader.transactions:v1`.
//!
//! Enable with `AGAVE_EVENTS=leader.transactions:v1=on` at startup or with
//! `set-event-filter`. Recording starts at a bank boundary. After connecting
//! or changing the filter, wait for a Created event before consuming a bank.
use {
    agave_event_system::{EventSystem, StreamConfig, event, stream_name},
    anyhow::{Context, Result},
    solana_runtime_transaction::leader_transaction_notifier::{
        DroppedLeaderNotifications, LeaderBankStatus, LeaderNotification, LeaderTransactionNotifier,
    },
    std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread::{self, JoinHandle},
        time::Duration,
    },
};

/// Best-effort observations from this validator while it is producing a block.
/// Match events by bank_id and reorder transactions by index. A bank may be abandoned.
/// A consumer joining after Created needs another source for the missing prefix.
/// Allow 8 KiB of transaction data (SIMD-0742) plus 128 bytes for event fields and the execution error.
#[event(max_serialized_size = 8320)]
#[derive(Debug, PartialEq, Eq)]
pub enum LeaderEvent {
    Created {
        slot: u64,
        parent: u64,
        bank_id: u64,
    },
    Transaction {
        slot: u64,
        bank_id: u64,
        index: u64,
        /// Complete serialized transaction as recorded.
        wire_transaction: Vec<u8>,
        /// Wincode-encoded TransactionError on failure, empty on success.
        error: Vec<u8>,
    },
    Frozen {
        slot: u64,
        parent: u64,
        bank_id: u64,
        transaction_count: u64,
    },
    Abandoned {
        slot: u64,
        parent: u64,
        bank_id: u64,
        transaction_count: u64,
    },
    /// Cumulative counts since validator startup, including queue or stream backpressure.
    Loss {
        transactions: u64,
        bank_statuses: u64,
    },
}

pub(crate) struct LeaderEventService {
    pub notifier: LeaderTransactionNotifier,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl LeaderEventService {
    pub fn new(system: &EventSystem) -> Result<Option<Self>> {
        if !cfg!(target_os = "linux") {
            return Ok(None);
        }
        let factory = system.create_stream::<LeaderEvent>(
            stream_name!("leader.transactions:v1"),
            StreamConfig {
                capacity: 1024,
                publisher_slots: 1,
                subscriber_slots: 8,
            },
        )?;
        let mut publisher = factory
            .try_create_publisher()
            .context("create local leader event publisher")?;
        let (notifier, receiver) =
            LeaderTransactionNotifier::controlled_channel(1024, publisher.is_enabled());
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let counters = notifier.clone();
        let worker = thread::Builder::new()
            .name("solLeaderEvents".into())
            .spawn(move || {
                let mut stream_loss = DroppedLeaderNotifications::default();
                let mut reported = DroppedLeaderNotifications::default();
                while !worker_stop.load(Ordering::Relaxed) {
                    let message = receiver.recv_timeout(Duration::from_millis(20)).ok();
                    let enabled = publisher.is_enabled();
                    counters.set_enabled(enabled);
                    let dropped = counters.dropped();
                    let loss = DroppedLeaderNotifications {
                        transactions: dropped
                            .transactions
                            .saturating_add(stream_loss.transactions),
                        bank_statuses: dropped
                            .bank_statuses
                            .saturating_add(stream_loss.bank_statuses),
                    };
                    if enabled
                        && loss != reported
                        && publisher
                            .publish(&LeaderEvent::Loss {
                                transactions: loss.transactions,
                                bank_statuses: loss.bank_statuses,
                            })
                            .is_ok()
                    {
                        reported = loss;
                    }
                    if let Some(message) = message {
                        if enabled {
                            dispatch(
                                message,
                                |event| publisher.publish(event).is_ok(),
                                &mut stream_loss,
                            );
                        } else {
                            match message {
                                LeaderNotification::Transactions(batch) => {
                                    stream_loss.transactions += batch.len() as u64
                                }
                                LeaderNotification::Bank(_) => stream_loss.bank_statuses += 1,
                            }
                        }
                    }
                }
            })?;
        Ok(Some(Self {
            notifier,
            stop,
            worker: Some(worker),
        }))
    }
}

impl Drop for LeaderEventService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            error!("local leader event publisher panicked");
        }
    }
}

fn dispatch(
    message: LeaderNotification,
    mut publish: impl FnMut(&LeaderEvent) -> bool,
    loss: &mut DroppedLeaderNotifications,
) {
    match message {
        LeaderNotification::Transactions(batch) => {
            for (offset, (wire, result)) in batch.transactions().enumerate() {
                let error = result.as_ref().err().map(wincode::serialize).transpose();
                if !error.is_ok_and(|error| {
                    publish(&LeaderEvent::Transaction {
                        slot: batch.slot,
                        bank_id: batch.bank_id,
                        index: (batch.starting_index + offset) as u64,
                        wire_transaction: wire.to_vec(),
                        error: error.unwrap_or_default(),
                    })
                }) {
                    loss.transactions += 1;
                }
            }
        }
        LeaderNotification::Bank(bank) => {
            let slot = bank.slot;
            let parent = bank.parent;
            let bank_id = bank.bank_id;
            let event = match bank.status {
                LeaderBankStatus::Created => LeaderEvent::Created {
                    slot,
                    parent,
                    bank_id,
                },
                LeaderBankStatus::Frozen { transaction_count } => LeaderEvent::Frozen {
                    slot,
                    parent,
                    bank_id,
                    transaction_count,
                },
                LeaderBankStatus::Abandoned { transaction_count } => LeaderEvent::Abandoned {
                    slot,
                    parent,
                    bank_id,
                    transaction_count,
                },
            };
            if !publish(&event) {
                loss.bank_statuses += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        solana_runtime_transaction::{
            leader_transaction_notifier::{LeaderBankNotification, LeaderTransactionBatch},
            runtime_transaction::RuntimeTransaction,
        },
        solana_transaction::Transaction,
        solana_transaction_error::TransactionError,
    };

    #[test]
    fn publishes_wire_bytes_execution_results_and_record_indices() {
        let tx = Transaction::new_with_payer(&[], Some(&solana_pubkey::Pubkey::new_unique()));
        let wire = wincode::serialize(&tx).unwrap();
        let tx = RuntimeTransaction::from_transaction_for_tests(tx);
        let mut batch = LeaderTransactionBatch::new(42, 7, 2, 256);
        batch.starting_index = 11;
        batch.push(&tx, Ok(())).unwrap();
        batch
            .push(&tx, Err(TransactionError::AccountNotFound))
            .unwrap();

        let mut indices = Vec::new();
        let mut loss = DroppedLeaderNotifications::default();
        dispatch(
            LeaderNotification::Transactions(batch),
            |event| {
                let LeaderEvent::Transaction {
                    slot,
                    bank_id,
                    index,
                    wire_transaction,
                    error,
                } = event
                else {
                    panic!("expected transaction")
                };
                assert_eq!((*slot, *bank_id), (42, 7));
                assert_eq!(*wire_transaction, wire);
                indices.push(*index);
                if *index == 11 {
                    assert!(error.is_empty());
                    true
                } else {
                    assert_eq!(
                        wincode::deserialize::<TransactionError>(error).unwrap(),
                        TransactionError::AccountNotFound
                    );
                    false
                }
            },
            &mut loss,
        );
        assert_eq!(indices, [11, 12]);
        for (status, expected) in [
            (
                LeaderBankStatus::Created,
                LeaderEvent::Created {
                    slot: 42,
                    parent: 40,
                    bank_id: 7,
                },
            ),
            (
                LeaderBankStatus::Frozen {
                    transaction_count: 13,
                },
                LeaderEvent::Frozen {
                    slot: 42,
                    parent: 40,
                    bank_id: 7,
                    transaction_count: 13,
                },
            ),
            (
                LeaderBankStatus::Abandoned {
                    transaction_count: 13,
                },
                LeaderEvent::Abandoned {
                    slot: 42,
                    parent: 40,
                    bank_id: 7,
                    transaction_count: 13,
                },
            ),
        ] {
            dispatch(
                LeaderNotification::Bank(LeaderBankNotification {
                    slot: 42,
                    parent: 40,
                    bank_id: 7,
                    status,
                }),
                |event| {
                    assert_eq!(*event, expected);
                    false
                },
                &mut loss,
            );
        }
        assert_eq!(
            loss,
            DroppedLeaderNotifications {
                transactions: 1,
                bank_statuses: 3
            }
        );
    }

    #[test]
    fn simd_0742_transaction_with_execution_error_fits_the_event_cell() {
        let event = LeaderEvent::Transaction {
            slot: u64::MAX,
            bank_id: u64::MAX,
            index: u64::MAX,
            wire_transaction: vec![0xff; 8192],
            error: wincode::serialize(&TransactionError::InstructionError(
                1,
                solana_instruction_error::InstructionError::Custom(u32::MAX),
            ))
            .unwrap(),
        };
        let mut cell =
            vec![0; std::mem::size_of::<<LeaderEvent as agave_event_system::Event>::QueueCell>()];
        agave_event_system::wincode::serialize_into(cell.as_mut_slice(), &event).unwrap();
        let decoded: LeaderEvent = agave_event_system::wincode::deserialize(&cell).unwrap();
        assert_eq!(event, decoded);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stream_can_be_enabled_after_validator_startup() {
        let directory = tempfile::tempdir().unwrap();
        let system = EventSystem::new(directory.path()).unwrap();
        let service = LeaderEventService::new(&system).unwrap().unwrap();
        let notifier = &service.notifier;
        notifier.start_bank(1);
        assert!(!notifier.observes(1));
        system.set_stream_policy("leader.transactions:v1=on".parse().unwrap());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        for bank_id in 2.. {
            notifier.start_bank(bank_id);
            if notifier.observes(bank_id) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "publisher missed the filter change"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn subscriber_receives_a_local_bank_without_a_plugin() {
        use agave_event_system::subscriber::StreamExplorer;
        let directory = tempfile::tempdir().unwrap();
        let system = EventSystem::new(directory.path()).unwrap();
        system.set_stream_policy("on".parse().unwrap());
        let service = LeaderEventService::new(&system).unwrap().unwrap();
        let mut subscriber = StreamExplorer::new(directory.path().to_path_buf())
            .available_streams()
            .next()
            .unwrap()
            .try_connect_typed::<LeaderEvent>()
            .unwrap();
        service.notifier.start_bank(7);
        service
            .notifier
            .notify_bank(LeaderBankNotification {
                slot: 42,
                parent: 40,
                bank_id: 7,
                status: LeaderBankStatus::Created,
            })
            .unwrap();
        let received = subscriber
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .decode()
            .unwrap();
        assert_eq!(
            received,
            LeaderEvent::Created {
                slot: 42,
                parent: 40,
                bank_id: 7
            }
        );
        let transaction =
            Transaction::new_with_payer(&[], Some(&solana_pubkey::Pubkey::new_unique()));
        let wire = wincode::serialize(&transaction).unwrap();
        let mut batch = LeaderTransactionBatch::new(42, 7, 1, wire.len());
        batch
            .push(
                &RuntimeTransaction::from_transaction_for_tests(transaction),
                Ok(()),
            )
            .unwrap();
        service.notifier.notify_transactions(batch).unwrap();
        service
            .notifier
            .notify_bank(LeaderBankNotification {
                slot: 42,
                parent: 40,
                bank_id: 7,
                status: LeaderBankStatus::Frozen {
                    transaction_count: 1,
                },
            })
            .unwrap();
        for expected in [
            LeaderEvent::Transaction {
                slot: 42,
                bank_id: 7,
                index: 0,
                wire_transaction: wire,
                error: vec![],
            },
            LeaderEvent::Frozen {
                slot: 42,
                parent: 40,
                bank_id: 7,
                transaction_count: 1,
            },
        ] {
            assert_eq!(
                subscriber
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .decode()
                    .unwrap(),
                expected
            );
        }
    }
}
