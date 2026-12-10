/*
 * Copyright 2022-2023 kb1000
 *
 * This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */
#![deny(rust_2018_idioms)]

use anyhow::Result;
use reqwest::redirect::Policy as RedirectPolicy;

mod fabric;
mod forge;
mod mojang;

#[tokio::main]
async fn main() -> Result<()> {
	let client = reqwest::Client::builder()
		.redirect(RedirectPolicy::none())
		.build()?;

	tokio::try_join!(
		async { tokio::spawn(mojang::fetch(client.clone())).await? },
		async { tokio::spawn(fabric::fetch(client.clone())).await? },
	)?;

	let minecraft_index = mojang::process()?;
	fabric::process(&minecraft_index)?;

	Ok(())
}

const CONCURRENT_FETCH_LIMIT: Option<usize> = Some(5);
