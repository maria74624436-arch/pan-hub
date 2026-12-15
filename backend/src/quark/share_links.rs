//! Create and revoke official shares. Local operation IDs prevent duplicate creation on retry.
use super::{manager::Manager, model::ShareRef, plan, Error, Result};
use rand::{distributions::Alphanumeric, Rng};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Protection {
    Public,
    Random,
    Custom,
}
#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CreateShare {
    pub request_id: String,
    pub fids: Vec<String>,
    pub title: String,
    pub expired_type: u8,
    pub protection: Protection,
    pub passcode: Option<String>,
}
#[derive(Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShareState {
    Pending,
    CommandFailed,
    Completed,
    Failed,
    Unconfirmed,
    Revoked,
}
#[derive(Clone, Serialize)]
pub struct ShareResult {
    pub url: String,
    pub passcode: Option<String>,
    pub expired_type: u8,
    pub expires_at: Option<i64>,
    pub title: String,
    pub text: String,
    pub command: Option<String>,
}
#[derive(Clone, Serialize)]
pub struct ShareView {
    pub id: String,
    pub state: ShareState,
    pub result: Option<ShareResult>,
    pub message: Option<String>,
    pub can_revoke: bool,
}
pub(super) struct ShareJob {
    request: CreateShare,
    code: String,
    task_id: Option<String>,
    share_id: Option<String>,
    view: ShareView,
    created: Instant,
}
fn invalid(message: &str) -> Error {
    Error::Invalid(message.into())
}
fn opaque(value: Option<&Value>) -> Result<String> {
    let value = value
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Protocol("分享响应缺少标识".into()))?;
    plan::valid_id(value)?;
    Ok(value.into())
}
fn validate(req: &CreateShare) -> Result<()> {
    if !plan::uuid(&req.request_id)
        || req.fids.is_empty()
        || req.fids.len() > 100
        || req.title.trim().is_empty()
        || req.title.chars().count() > 128
        || req.title.chars().any(char::is_control)
        || !(1..=4).contains(&req.expired_type)
    {
        return Err(invalid(
            "请选择1到100个文件或目录，并设置有效的分享标题与有效期",
        ));
    }
    let mut ids = HashSet::new();
    for fid in &req.fids {
        plan::valid_id(fid)?;
        if fid == "0" || !ids.insert(fid) {
            return Err(invalid("分享文件标识重复或无效"));
        }
    }
    let code = req.passcode.as_deref().unwrap_or("");
    if req.protection == Protection::Custom {
        if code.len() != 4 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(invalid("自定义提取码必须是4位字母或数字，区分大小写"));
        }
    } else if !code.is_empty() {
        return Err(invalid("仅自定义提取码模式可指定密码"));
    }
    Ok(())
}
fn failure(error: &Error) -> String {
    match error {
        Error::Api(41002) => "分享数量超过限制，请减少选择项".into(),
        Error::Api(41004) => "文件已不存在，无法创建分享".into(),
        Error::Api(41005 | 41026 | 41028) => "所选内容暂不支持分享，请在官方客户端查看详情".into(),
        Error::Api(41025) => "目录层数超过分享限制".into(),
        Error::Api(41029 | 41060) => "账号当前不能创建分享，请在官方客户端查看原因".into(),
        _ => error.to_string(),
    }
}
fn result(data: &Value, job: &ShareJob) -> Result<ShareResult> {
    let url = data
        .get("share_url")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Protocol("分享未返回链接".into()))?;
    let reference = ShareRef {
        url: url.trim_end_matches('/').into(),
        path: "_".into(),
    };
    reference.pwd_id()?;
    let code = data.get("passcode").and_then(Value::as_str).unwrap_or("");
    let expected_type = if job.request.protection == Protection::Public {
        1
    } else {
        2
    };
    if data.get("url_type").and_then(Value::as_u64) != Some(expected_type)
        || data.get("expired_type").and_then(Value::as_u64) != Some(job.request.expired_type.into())
        || code != job.code
    {
        return Err(Error::Protocol(
            "夸克返回的分享设置与本次请求不一致，请取消本次分享后重试".into(),
        ));
    }
    let expires_at = data
        .get("expired_at")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
        .map(|v| if v > 100_000_000_000 { v / 1000 } else { v });
    let text = format!(
        "我用夸克网盘分享了「{}」\n链接：{}{}",
        job.request.title,
        reference.url,
        if code.is_empty() {
            String::new()
        } else {
            format!("?pwd={code}\n提取码：{code}")
        }
    );
    Ok(ShareResult {
        url: reference.url,
        passcode: (!code.is_empty()).then(|| code.into()),
        expired_type: job.request.expired_type,
        expires_at,
        title: job.request.title.clone(),
        text,
        command: None,
    })
}
impl Manager {
    pub async fn create_share_link(&self, request: CreateShare) -> Result<ShareView> {
        validate(&request)?;
        self.ensure_account_ready()?;
        if self.closing.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        let mut jobs = self.share_links.lock().await;
        if let Some(job) = jobs.get(&request.request_id) {
            if job.request != request {
                return Err(Error::Conflict("同一创建请求不能更换文件或分享设置".into()));
            }
            return Ok(job.view.clone());
        }
        jobs.retain(|_, job| job.created.elapsed() < Duration::from_secs(3600));
        if jobs.len() >= 32 {
            return Err(Error::Conflict("分享操作过于频繁，请稍后重试".into()));
        }
        let code = match request.protection {
            Protection::Public => String::new(),
            Protection::Custom => request.passcode.clone().unwrap(),
            Protection::Random => rand::thread_rng()
                .sample_iter(&Alphanumeric)
                .take(4)
                .map(char::from)
                .collect(),
        };
        let id = request.request_id.clone();
        let body = json!({"fid_list":request.fids,"title":request.title,"url_type":if request.protection==Protection::Public{1}else{2},"passcode":code,"expired_type":request.expired_type,"support_error_code":["41060"]});
        // Insert before POST. An interrupted or ambiguous response must not trigger another POST.
        jobs.insert(
            id.clone(),
            ShareJob {
                request,
                code,
                task_id: None,
                share_id: None,
                created: Instant::now(),
                view: ShareView {
                    id: id.clone(),
                    state: ShareState::Unconfirmed,
                    result: None,
                    can_revoke: false,
                    message: Some(
                        "创建结果尚未确认，请先在官方客户端检查分享记录，勿直接重新创建".into(),
                    ),
                },
            },
        );
        let data = self
            .api
            .request_to(
                Method::POST,
                "/1/clouddrive/share",
                &[],
                Some(body),
                false,
                true,
                &self.shutting_down.child_token(),
            )
            .await;
        let job = jobs.get_mut(&id).ok_or(Error::Storage)?;
        match data {
            Ok(data) => {
                job.task_id = Some(opaque(data.get("task_id"))?);
                job.view.state = ShareState::Pending;
                job.view.message = None;
            }
            Err(error @ Error::Api(_)) | Err(error @ Error::AccountRequired) => {
                job.view.state = ShareState::Failed;
                job.view.message = Some(failure(&error));
            }
            Err(_) => {}
        }
        Ok(job.view.clone())
    }
    pub async fn share_link_status(&self, id: &str) -> Result<ShareView> {
        if !plan::uuid(id) {
            return Err(Error::NotFound);
        }
        self.ensure_account_ready()?;
        let mut jobs = self.share_links.lock().await;
        let job = jobs.get_mut(id).ok_or(Error::NotFound)?;
        if job.view.state != ShareState::Pending && job.view.state != ShareState::CommandFailed {
            return Ok(job.view.clone());
        }
        let cancel = self.shutting_down.child_token();
        if job.view.result.is_some() {
            self.finish_share_command(job, &cancel).await;
            return Ok(job.view.clone());
        }
        let task_id = job.task_id.as_ref().ok_or(Error::Storage)?;
        let data = self
            .api
            .request_to(
                Method::GET,
                "/1/clouddrive/task",
                &[("task_id", task_id.clone()), ("retry_index", "0".into())],
                None,
                false,
                true,
                &cancel,
            )
            .await?;
        match data.get("status").and_then(Value::as_u64) {
            Some(0 | 1) => {}
            Some(2) => {
                if job.share_id.is_none() {
                    job.share_id = Some(opaque(data.get("share_id"))?);
                }
                job.view.can_revoke = true;
                let data = self
                    .api
                    .request_to(
                        Method::POST,
                        "/1/clouddrive/share/password",
                        &[],
                        Some(json!({"share_id":job.share_id})),
                        false,
                        true,
                        &cancel,
                    )
                    .await?;
                match result(&data, job) {
                    Ok(result) => {
                        job.view.result = Some(result);
                        self.finish_share_command(job, &cancel).await;
                    }
                    Err(error) => {
                        job.view.state = ShareState::Failed;
                        job.view.message = Some(failure(&error));
                    }
                }
            }
            Some(3 | 4) => {
                job.share_id = data.get("share_id").and_then(|v| opaque(Some(v)).ok());
                job.view.can_revoke = job.share_id.is_some();
                job.view.state = ShareState::Failed;
                job.view.message = Some(
                    "夸克未完成分享创建，可能需要审核或账号不支持；请在官方客户端查看详情".into(),
                );
            }
            _ => return Err(Error::Protocol("分享任务状态无效".into())),
        }
        Ok(job.view.clone())
    }
    async fn finish_share_command(
        &self,
        job: &mut ShareJob,
        cancel: &tokio_util::sync::CancellationToken,
    ) {
        let Some(result) = job.view.result.as_mut() else {
            return;
        };
        match self
            .api
            .create_share_command(
                &result.url,
                result.passcode.as_deref().unwrap_or(""),
                &result.title,
                cancel,
            )
            .await
        {
            Ok(command) => {
                result.text=format!("我用夸克网盘给你分享了「{}」，点击链接或复制整段内容，打开「夸克网盘APP」即可获取。\n{}\n链接：{}{}",result.title,command,result.url,result.passcode.as_ref().map(|code|format!("?pwd={code}\n提取码：{code}")).unwrap_or_default());
                result.command = Some(command);
                job.view.state = ShareState::Completed;
                job.view.message = None;
            }
            Err(error) => {
                job.view.state = ShareState::CommandFailed;
                job.view.message=Some(format!("分享链接已创建，官方口令生成或验证失败：{}。可重试生成口令，也可取消本次分享；不会重复创建链接。",error));
            }
        }
    }
    pub async fn revoke_share_link(&self, id: &str) -> Result<ShareView> {
        if !plan::uuid(id) {
            return Err(Error::NotFound);
        }
        self.ensure_account_ready()?;
        let mut jobs = self.share_links.lock().await;
        let job = jobs.get_mut(id).ok_or(Error::NotFound)?;
        if job.view.state == ShareState::Revoked {
            return Ok(job.view.clone());
        }
        let share_id = job
            .share_id
            .as_ref()
            .ok_or_else(|| Error::Conflict("分享尚未返回标识，请先检查创建结果".into()))?;
        self.api
            .request_to(
                Method::POST,
                "/1/clouddrive/share/delete",
                &[],
                Some(json!({"share_ids":[share_id]})),
                false,
                true,
                &self.shutting_down.child_token(),
            )
            .await?;
        job.view.state = ShareState::Revoked;
        job.view.result = None;
        job.view.can_revoke = false;
        job.view.message = Some("本次分享已取消".into());
        Ok(job.view.clone())
    }
}
