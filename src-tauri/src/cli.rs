
use crate::store::*;
use serde_json::{json, Value};
use std::fs;

fn flag(args: &[String], name: &str) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().cloned();
        }
    }
    None
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn parse_bool(v: &str) -> bool {
    matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

fn resolve_password(rest: &[String]) -> Option<String> {
    if let Some(p) = flag(rest, "--password") {
        return Some(p);
    }
    std::env::var("ZSW_PASSWORD").ok().filter(|p| !p.is_empty())
}

fn ok(v: Value) -> String {
    let mut m = v.as_object().cloned().unwrap_or_default();
    m.insert("ok".into(), Value::Bool(true));
    serde_json::to_string_pretty(&Value::Object(m)).unwrap()
}

fn err(e: &str) -> String {
    serde_json::to_string_pretty(&json!({ "ok": false, "error": e })).unwrap()
}

pub fn run(args: &[String]) -> (String, i32) {
    let mut lang_override: Option<crate::i18n::Lang> = None;
    let args: Vec<String> = {
        let mut out = vec![];
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if a == "--lang" {
                if let Some(l) = it.next().and_then(|v| crate::i18n::Lang::parse(v)) {
                    lang_override = Some(l);
                }
            } else {
                out.push(a.clone());
            }
        }
        out
    };
    let paths = Paths::detect();
    // 让 `--cli diag` / `claim-preview` 能读写与 GUI 相同的日志文件
    crate::flowlog::init_default();

    if let Some(l) = lang_override {
        crate::i18n::set(l);
    } else {
        crate::i18n::init_from_settings(&load_settings(&paths));
    }

    let Some(cmd) = args.first().cloned() else {
        return (err(&crate::i18n::tr("cli.missing_cmd")), 2);
    };
    let rest = &args[1..];

    let out = match cmd.as_str() {
        "state" => match get_state(&paths) {
            Ok(st) => ok(serde_json::to_value(st).unwrap_or(Value::Null)),
            Err(e) => return (err(&e), 1),
        },
        "list" => {
            let accounts = list_accounts(&paths);
            match accounts {
                Ok(a) => ok(json!({
                    "accounts": a.iter().map(|x| json!({
                        "id": x.id, "name": x.name, "created_at": x.created_at,
                        "updated_at": x.updated_at, "hash": x.hash,
                    })).collect::<Vec<_>>()
                })),
                Err(e) => return (err(&e), 1),
            }
        }
        "capture" => {
            let name = flag(rest, "--name");
            match capture_current(&paths, name, false) {
                Ok(a) => ok(json!({ "id": a.id, "name": a.name })),
                Err(e) => return (err(&e), 1),
            }
        }
        "rename" => {
            let (Some(id), Some(name)) = (flag(rest, "--id"), flag(rest, "--name")) else {
                return (err(&crate::i18n::tr("cli.usage.rename")), 2);
            };
            match rename_account(&paths, &id, &name) {
                Ok(a) => ok(json!({ "id": a.id, "name": a.name })),
                Err(e) => return (err(&e), 1),
            }
        }
        "delete" => {
            let Some(id) = flag(rest, "--id") else {
                return (err(&crate::i18n::tr("cli.usage.delete")), 2);
            };
            match delete_account(&paths, &id) {
                Ok(()) => ok(json!({ "deleted": id })),
                Err(e) => return (err(&e), 1),
            }
        }
        "update" => {
            let Some(id) = flag(rest, "--id") else {
                return (err(&crate::i18n::tr("cli.usage.update")), 2);
            };
            match update_account_from_live(&paths, &id) {
                Ok(a) => ok(json!({ "id": a.id, "name": a.name, "hash": a.hash })),
                Err(e) => return (err(&e), 1),
            }
        }
        "switch" => {
            let Some(id) = flag(rest, "--id") else {
                return (err(&crate::i18n::tr("cli.usage.switch")), 2);
            };
            let force = has_flag(rest, "--force");
            let settings = load_settings(&paths);
            let restart = if has_flag(rest, "--restart") {
                true
            } else if has_flag(rest, "--no-restart") {
                false
            } else {
                settings.launch_after_switch()
            };
            let hot = if let Some(v) = flag(rest, "--hot") {
                parse_bool(&v)
            } else if has_flag(rest, "--no-hot") {
                false
            } else {
                settings.hot_switch()
            };
            match switch_to(&paths, &id, force, restart, hot) {
                Ok(r) => {
                    if let Some(p) = &r.probe {
                        let msg = crate::probe::probe_message(p);
                        if !msg.is_empty() {
                            eprintln!("{msg}");
                        }
                    }
                    ok(serde_json::to_value(&r).unwrap_or(Value::Null))
                }
                Err(e) => return (err(&e), 1),
            }
        }
        "kill" => match kill_zcode() {
            Ok(true) => ok(json!({ "killed": true })),
            Ok(false) => return (err(&crate::i18n::tr("err.zcode.kill_timeout")), 1),
            Err(e) => return (err(&e), 1),
        },
        "quota" => {
            let res = match flag(rest, "--id") {
                Some(id) => account_quota(&paths, &id),
                None => live_quota(&paths),
            };
            match res {
                Ok(q) => ok(serde_json::to_value(&q).unwrap_or(Value::Null)),
                Err(e) => return (err(&e), 1),
            }
        }
        "claim-preview" => {
            let only = flag(rest, "--id");
            let accounts = match list_accounts(&paths) {
                Ok(a) => a,
                Err(e) => return (err(&e), 1),
            };
            let mut any = false;
            let mut items = vec![];
            for acc in accounts.iter().filter(|a| only.as_deref().map_or(true, |id| id == a.id)) {
                let res = ensure_virtual_device_mid(&paths, &acc.id).and_then(|mid| {
                    crate::claim::collect_claimable_plans_diag(&paths.home, &acc.credentials, acc.config.as_ref(), mid)
                });
                match res {
                    Ok((plans, diag)) => {
                        if !plans.is_empty() {
                            any = true;
                        }
                        // 与 GUI 刷新同源的一行摘要，便于两端日志对比
                        let version = crate::changelog::version_status(&paths.home);
                        let token = crate::claim::token_source(
                            &acc.credentials,
                            acc.config.as_ref(),
                            &crate::zcrypto::default_secret(&paths.home),
                        );
                        crate::flowlog::log(
                            "claim",
                            "refresh",
                            &crate::diag::refresh_line(&acc.id, &version.reported, token, &diag, plans.len()),
                        );
                        items.push(json!({
                            "id": acc.id,
                            "name": acc.name,
                            "plans": plans,
                            "diag": diag,
                        }));
                    }
                    Err(e) => items.push(json!({
                        "id": acc.id,
                        "name": acc.name,
                        "error": e,
                    })),
                }
            }
            ok(json!({ "anyClaimable": any, "accounts": items }))
        }
        // 诊断用：原样打印上游响应，排查「看不到活动 / 生效时间取自哪个字段」。
        // --only preview|marketing|current 可只跑一个通道。
        "claim-raw" => {
            let Some(id) = flag(rest, "--id") else {
                return (err("--id required"), 1);
            };
            let acc = match load_account(&paths, &id) {
                Ok(a) => a,
                Err(e) => return (err(&e), 1),
            };
            let mid = match ensure_virtual_device_mid(&paths, &id) {
                Ok(m) => m,
                Err(e) => return (err(&e), 1),
            };
            let only = flag(rest, "--only");
            let want = |k: &str| only.as_deref().map_or(true, |o| o == k);
            let pick = |r: Result<Value, String>| match r {
                Ok(v) => v,
                Err(e) => json!({ "error": e }),
            };
            // 诊断命令：先把版本缓存刷新到最新（缓存新鲜时 refresh_cache 内部直接返回）
            crate::changelog::refresh_cache(&paths.home);
            let version = crate::changelog::version_status(&paths.home);
            let token_source = crate::claim::token_source(
                &acc.credentials,
                acc.config.as_ref(),
                &crate::zcrypto::default_secret(&paths.home),
            );
            let masked_mid = if mid.len() > 8 { format!("{}…", &mid[..8]) } else { mid.clone() };
            let mut out = serde_json::Map::new();
            if want("preview") {
                out.insert(
                    "preview".into(),
                    pick(crate::claim::raw_preview(
                        &paths.home,
                        &acc.credentials,
                        acc.config.as_ref(),
                        Some(mid.clone()),
                    )),
                );
            }
            if want("marketing") {
                out.insert(
                    "marketing".into(),
                    pick(crate::claim::raw_marketing(
                        &paths.home,
                        &acc.credentials,
                        acc.config.as_ref(),
                        Some(mid.clone()),
                    )),
                );
            }
            if want("current") {
                out.insert(
                    "current".into(),
                    pick(crate::claim::raw_current(
                        &paths.home,
                        &acc.credentials,
                        acc.config.as_ref(),
                        Some(mid.clone()),
                    )),
                );
            }
            // 「为什么看不到活动」的自助诊断：版本 / token 来源 / 设备号（掩码）一次给全，不含 token
            out.insert(
                "_meta".into(),
                json!({
                    "accountName": acc.name,
                    "appVersion": version.reported,
                    "latestVersion": version.latest,
                    "bundledVersion": version.bundled,
                    "versionStale": version.stale,
                    "constantBehind": version.constant_behind,
                    "userAgent": format!("ZCode/{}", version.reported),
                    "tokenSource": token_source,
                    "hasZcodeJwt": token_source == "zcodejwt",
                    "deviceMidMasked": masked_mid,
                }),
            );
            ok(Value::Object(out))
        }
        // 诊断用：查该账号「已生效」的套餐（billing/current）+ 本地领取历史。
        // 用于区分「服务端没下发活动（无资格）」与「已经领过了（此处或别处）」。
        "claim-current" => {
            let Some(id) = flag(rest, "--id") else {
                return (err("--id required"), 1);
            };
            let acc = match load_account(&paths, &id) {
                Ok(a) => a,
                Err(e) => return (err(&e), 1),
            };
            let mid = match ensure_virtual_device_mid(&paths, &id) {
                Ok(m) => m,
                Err(e) => return (err(&e), 1),
            };
            // 重登会换 accountId：历史按 userId 兜底匹配
            let user_id = crate::zcrypto::account_identity(&acc.credentials, &paths.home).user_id;
            match crate::claim::fetch_active_plans(
                &paths.home,
                &acc.credentials,
                acc.config.as_ref(),
                Some(mid),
            ) {
                Ok(plans) => ok(json!({
                    "id": acc.id,
                    "name": acc.name,
                    "userId": user_id,
                    "plans": plans,
                    "history": claim_history_for(&paths, &id, user_id.as_deref()),
                })),
                Err(e) => return (err(&e), 1),
            }
        }
        // 诊断导出：打印脱敏 JSON（版本 / 通道状态 / 刷新摘要），用户可直接复制发送。
        "diag" => {
            let id = flag(rest, "--id");
            crate::diag::build_text(&paths, id.as_deref())
        }
        "behavior" => {
            let las = flag(rest, "--launch-after-switch");
            let ctt = flag(rest, "--close-to-tray");
            let mut s = load_settings(&paths);
            if let Some(v) = las {
                s.launch_after_switch = Some(parse_bool(&v));
            }
            if let Some(v) = ctt {
                s.close_to_tray = Some(parse_bool(&v));
            }
            match save_settings(&paths, &s) {
                Ok(()) => ok(json!({
                    "launch_after_switch": s.launch_after_switch(),
                    "close_to_tray": s.close_to_tray(),
                })),
                Err(e) => return (err(&e), 1),
            }
        }
        "export" => {
            let (Some(id), Some(out_path)) = (flag(rest, "--id"), flag(rest, "--out")) else {
                return (err(&crate::i18n::tr("cli.usage.export")), 2);
            };
            let Some(password) = resolve_password(rest) else {
                return (err(&crate::i18n::tr("cli.pw_hint")), 2);
            };
            match load_account(&paths, &id) {
                Ok(a) => {
                    let payload = export_bundle_value(std::slice::from_ref(&a));
                    match crate::cipher::seal(&payload, &password, crate::cipher::FORMAT_BUNDLE) {
                        Ok(sealed) => match serde_json::to_string_pretty(&sealed) {
                            Ok(body) => match atomic_write(std::path::Path::new(&out_path), &(body + "\n")) {
                                Ok(()) => ok(json!({ "out": out_path, "encrypted": true })),
                                Err(e) => return (err(&crate::i18n::trf("err.write", &[("e", &e)])), 1),
                            },
                            Err(e) => return (err(&crate::i18n::trf("err.serialize", &[("e", &e.to_string())])), 1),
                        },
                        Err(e) => return (err(&e), 1),
                    }
                }
                Err(e) => return (err(&e), 1),
            }
        }
        "export-all" => {
            let Some(out_path) = flag(rest, "--out") else {
                return (err(&crate::i18n::tr("cli.usage.export_all")), 2);
            };
            let Some(password) = resolve_password(rest) else {
                return (err(&crate::i18n::tr("cli.pw_hint")), 2);
            };
            match list_accounts(&paths).map(|a| export_bundle_value(&a)) {
                Ok(payload) => match crate::cipher::seal(&payload, &password, crate::cipher::FORMAT_BUNDLE) {
                    Ok(sealed) => match atomic_write(std::path::Path::new(&out_path), &(serde_json::to_string_pretty(&sealed).unwrap() + "\n")) {
                        Ok(()) => ok(json!({ "out": out_path, "encrypted": true })),
                        Err(e) => return (err(&crate::i18n::trf("err.write", &[("e", &e)])), 1),
                    },
                    Err(e) => return (err(&e), 1),
                },
                Err(e) => return (err(&e), 1),
            }
        }
        "import" => {
            let Some(file) = flag(rest, "--file") else {
                return (err(&crate::i18n::tr("cli.usage.import")), 2);
            };
            let raw = match fs::read_to_string(&file) {
                Ok(r) => r,
                Err(e) => return (err(&crate::i18n::trf("cli.read_fail", &[("e", &e.to_string())])), 1),
            };
            let v: Value = match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(e) => return (err(&crate::i18n::trf("cli.json_fail", &[("e", &e.to_string())])), 1),
            };
            if !crate::cipher::is_sealed(&v) {
                return (err(&crate::i18n::tr("err.import.not_sealed_plain")), 2);
            }
            if v.get("format").and_then(|f| f.as_str()) != Some(crate::cipher::FORMAT_BUNDLE) {
                return (err(&crate::i18n::tr("err.import.not_bundle_plain")), 2);
            }
            let Some(password) = resolve_password(rest) else {
                return (err(&crate::i18n::tr("cli.pw_hint")), 2);
            };
            let entries = match crate::cipher::open(&v, &password) {
                Ok(payload) => vec![(file, payload)],
                Err(e) => return (err(&e), 1),
            };
            match import_values(&paths, &entries) {
                Ok(rep) => ok(serde_json::to_value(&rep).unwrap_or(Value::Null)),
                Err(e) => return (err(&e), 1),
            }
        }
        "setpath" => {
            let Some(p) = flag(rest, "--path") else {
                return (err(&crate::i18n::tr("cli.usage.setpath")), 2);
            };
            let mut s = load_settings(&paths);
            s.zcode_path = Some(p);
            match save_settings(&paths, &s) {
                Ok(()) => ok(json!({})),
                Err(e) => return (err(&e), 1),
            }
        }
        "launch" => {
            let (p, ok_path) = effective_zcode_path(&paths);
            if !ok_path {
                return (err(&crate::i18n::trf("err.zcode.path_invalid", &[("p", &p)])), 1);
            }
            match launch_zcode(&p) {
                Ok(()) => ok(json!({ "launched": p })),
                Err(e) => return (err(&e), 1),
            }
        }
        other => return (err(&crate::i18n::trf("cli.unknown_cmd", &[("cmd", other)])), 2),
    };
    (out, 0)
}
