use super::*;
use opentelemetry_proto::tonic::collector::{
    logs::v1::{
        ExportLogsServiceRequest, ExportLogsServiceResponse,
        logs_service_server::{LogsService, LogsServiceServer},
    },
    metrics::v1::{
        ExportMetricsServiceRequest, ExportMetricsServiceResponse,
        metrics_service_server::{MetricsService, MetricsServiceServer},
    },
    trace::v1::{
        ExportTracePartialSuccess, ExportTraceServiceRequest, ExportTraceServiceResponse,
        trace_service_server::{TraceService, TraceServiceServer},
    },
};

#[derive(Default)]
pub(crate) struct Received {
    pub(crate) traces: Vec<ExportTraceServiceRequest>,
    pub(crate) logs: Vec<ExportLogsServiceRequest>,
    pub(crate) metrics: Vec<ExportMetricsServiceRequest>,
    pub(crate) headers: Vec<tonic::metadata::MetadataMap>,
}
#[derive(Clone, Default)]
pub(crate) struct Receiver {
    pub(crate) received: Arc<Mutex<Received>>,
    partial: bool,
    stalled: bool,
}
#[tonic::async_trait]
impl TraceService for Receiver {
    async fn export(
        &self,
        request: tonic::Request<ExportTraceServiceRequest>,
    ) -> std::result::Result<tonic::Response<ExportTraceServiceResponse>, tonic::Status> {
        if self.stalled {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        let mut received = self.received.lock().unwrap();
        received.headers.push(request.metadata().clone());
        received.traces.push(request.into_inner());
        Ok(tonic::Response::new(ExportTraceServiceResponse {
            partial_success: self.partial.then(|| ExportTracePartialSuccess {
                rejected_spans: 1,
                error_message: "synthetic rejection".into(),
            }),
        }))
    }
}
#[tonic::async_trait]
impl LogsService for Receiver {
    async fn export(
        &self,
        request: tonic::Request<ExportLogsServiceRequest>,
    ) -> std::result::Result<tonic::Response<ExportLogsServiceResponse>, tonic::Status> {
        if self.stalled {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        let mut received = self.received.lock().unwrap();
        received.headers.push(request.metadata().clone());
        received.logs.push(request.into_inner());
        Ok(tonic::Response::new(ExportLogsServiceResponse::default()))
    }
}
#[tonic::async_trait]
impl MetricsService for Receiver {
    async fn export(
        &self,
        request: tonic::Request<ExportMetricsServiceRequest>,
    ) -> std::result::Result<tonic::Response<ExportMetricsServiceResponse>, tonic::Status> {
        if self.stalled {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        let mut received = self.received.lock().unwrap();
        received.headers.push(request.metadata().clone());
        received.metrics.push(request.into_inner());
        Ok(tonic::Response::new(ExportMetricsServiceResponse::default()))
    }
}
pub struct Server {
    pub(crate) receiver: Receiver,
    endpoint: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}
impl Server {
    pub fn open(partial: bool) -> Self {
        Self::with_stall(partial, false)
    }
    pub(crate) fn with_stall(partial: bool, stalled: bool) -> Self {
        let receiver = Receiver {
            partial,
            stalled,
            ..Default::default()
        };
        let services = receiver.clone();
        let (port_tx, port_rx) = std::sync::mpsc::sync_channel(1);
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let join = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    port_tx.send(listener.local_addr().unwrap().port()).unwrap();
                    tonic::transport::Server::builder()
                        .add_service(TraceServiceServer::new(services.clone()))
                        .add_service(LogsServiceServer::new(services.clone()))
                        .add_service(MetricsServiceServer::new(services))
                        .serve_with_incoming_shutdown(
                            tokio_stream::wrappers::TcpListenerStream::new(listener),
                            async {
                                let _ = stopped.await;
                            },
                        )
                        .await
                        .unwrap();
                });
        });
        Self {
            receiver,
            endpoint: format!("http://127.0.0.1:{}", port_rx.recv().unwrap()),
            stop: Some(stop),
            join: Some(join),
        }
    }
    pub fn profile(&self) -> TelemetryProfile {
        TelemetryProfile {
            endpoint: self.endpoint.clone(),
            headers: [("x-velune-synthetic".into(), "allowed".into())].into(),
            sample_ratio: 1.0,
        }
    }
    pub fn operations(&self) -> Vec<String> {
        let received = self.receiver.received.lock().unwrap();
        received
            .traces
            .iter()
            .flat_map(|request| &request.resource_spans)
            .flat_map(|rs| &rs.scope_spans)
            .flat_map(|ss| &ss.spans)
            .flat_map(|span| &span.attributes)
            .filter(|a| a.key == "velune.operation")
            .filter_map(|a| a.value.as_ref())
            .filter_map(|v| match &v.value {
                Some(opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue(v)) => {
                    Some(v.clone())
                }
                _ => None,
            })
            .filter(|name| name != "telemetry.activated")
            .collect()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop.take().unwrap().send(());
        let _ = self.join.take().unwrap().join();
    }
}

impl Server {
    pub fn signals(&self) -> [String; 3] {
        let data = self.receiver.received.lock().unwrap();
        [
            format!("{:?}", data.traces),
            format!("{:?}", data.logs),
            format!("{:?}", data.metrics),
        ]
    }
}

impl Server {
    pub fn operation_outcomes(&self, name: &str) -> Vec<(String, Option<String>)> {
        use opentelemetry_proto::tonic::common::v1::any_value::Value;
        let received = self.receiver.received.lock().unwrap();
        received
            .traces
            .iter()
            .flat_map(|batch| &batch.resource_spans)
            .flat_map(|resource| &resource.scope_spans)
            .flat_map(|scope| &scope.spans)
            .filter_map(|span| {
                let attribute = |key| {
                    let attr = span.attributes.iter().find(|attr| attr.key == key)?;
                    match attr.value.as_ref()?.value.as_ref()? {
                        Value::StringValue(value) => Some(value.clone()),
                        _ => None,
                    }
                };
                if attribute("velune.operation").as_deref() != Some(name) {
                    return None;
                }
                Some((attribute("velune.outcome")?, attribute("error.type")))
            })
            .collect()
    }
}
