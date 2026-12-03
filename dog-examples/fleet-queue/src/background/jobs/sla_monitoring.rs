use crate::services::FleetParams;
use async_trait::async_trait;
use dog_core::tenant::TenantContext;
use dog_queue::{Job, JobError, JobPriority};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SLAMonitoringJob {
    pub delivery_id: String,
    pub customer_tier: String,
    pub promised_delivery_time: String,
    pub sla_threshold_minutes: i32,
}

impl SLAMonitoringJob {
    pub fn new(
        delivery_id: String,
        customer_tier: String,
        promised_delivery_time: String,
        sla_threshold_minutes: i32,
    ) -> Self {
        Self {
            delivery_id,
            customer_tier,
            promised_delivery_time,
            sla_threshold_minutes,
        }
    }
}

#[async_trait]
impl Job for SLAMonitoringJob {
    type Context = crate::background::FleetContext;
    type Result = String;

    const JOB_TYPE: &'static str = "sla_monitoring";
    const PRIORITY: JobPriority = JobPriority::High;
    const MAX_RETRIES: u32 = 3;

    async fn execute(&self, ctx: Self::Context) -> std::result::Result<Self::Result, JobError> {
        let tenant_ctx = TenantContext::new(ctx.tenant_id.clone());
        let params = FleetParams {
            path: "/operations".into(),
            ..Default::default()
        };

        let operations_service = ctx
            .app
            .service("operations")
            .map_err(|e| JobError::Permanent(format!("Operations service not found: {}", e)))?;

        let event_id = format!(
            "sla-{}-{}",
            self.delivery_id,
            jiff::Timestamp::now().as_millisecond()
        );
        let event_time = jiff::Timestamp::now()
            .strftime("%Y-%m-%dT%H:%M:%S")
            .to_string();
        let query = serde_json::json!({
            "operation-id": &event_id,
            "status": "completed",
            "query": format!(
                "insert $e isa operation-event, has id \"{id}\", has operation-id \"{id}\", has job-type \"sla_monitoring\", has event-status \"completed\", has event-time {ts};",
                id = event_id,
                ts = event_time
            )
        });

        operations_service
            .custom(tenant_ctx, "write", Some(query), params)
            .await
            .map_err(|e| JobError::Retryable(format!("Failed to record SLA event: {}", e)))?;

        Ok(format!(
            "SLA event recorded for delivery: {}",
            self.delivery_id
        ))
    }
}
