use super::super::remote_error;
use velune_mcp::Code;
use velune_remote::RemoteError;

#[test]
fn remote_configuration_errors_keep_the_producers_classification() {
    let configuration = remote_error(RemoteError::Configuration);
    assert_eq!(configuration.code, Code::InvalidArgument);
    assert_eq!(configuration.message, "远控配置无效");
    let cause = &configuration.details.as_ref().unwrap()["cause"];
    assert_eq!(cause["class"], "rejected_input");
    assert_eq!(cause["code"], "configuration");

    let capacity = remote_error(RemoteError::Capacity);
    assert_eq!(capacity.code, Code::Busy);
    assert_eq!(
        capacity.message,
        "远控容量已满，请稍后重试或复用已有请求会话"
    );
    let cause = &capacity.details.as_ref().unwrap()["cause"];
    assert_eq!(cause["class"], "busy");
    assert_eq!(cause["code"], "capacity");
}
