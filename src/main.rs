use std::{env, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};
use seren::{Agy, Probe};

fn main() -> Result<()> {
	let home = env::var_os("HOME").context("缺少 HOME")?;
	let probe = Probe::new(PathBuf::from(home).join("agents-tmp/seren"), Agy::default());
	let args: Vec<_> = env::args().skip(1).collect();
	match args.as_slice() {
		[action] if action == "prepare" => {
			let (run, receipt) = probe.prepare()?;
			println!(
				"账号 A 两轮验证通过。原会话 ID 为 {}",
				receipt.conversation_id
			);
			println!("请在官方 agy 中手动切换到 B 后运行 seren resume {run}");
		}
		[action, run] if action == "resume" => {
			let evidence = probe.resume(run.parse()?)?;
			println!(
				"已检测到不同的 Google 登录，原会话 ID 为 {}",
				evidence.conversation_id
			);
			ensure!(
				evidence.context_matched,
				"回复未匹配两轮标记和顺序规则，不能确认上下文完整"
			);
			println!("两轮随机标记和顺序规则均匹配。此结果仅覆盖本次对话样本。");
		}
		_ => bail!("用法：seren prepare 或 seren resume <实验 ID>"),
	}
	Ok(())
}
