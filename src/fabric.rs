/*
 * Copyright 2022-2023 kb1000
 *
 * This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */
use std::collections::BTreeSet;
use std::path::Path;
use std::{cmp, fs};

use anyhow::{Context, Result, anyhow, ensure};
use chrono::{DateTime, Utc};
use futures::{StreamExt, TryStreamExt};
use helixlauncher_meta as helix;
use helixlauncher_meta::index::Index;
use helixlauncher_meta::util::GradleSpecifier;
use reqwest::header::{CONTENT_LENGTH, LAST_MODIFIED, LOCATION};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};

use crate::CONCURRENT_FETCH_LIMIT;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct MappingVersion {
	version: String,
	stable: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug)]
struct IntermediaryCache {
	download: Option<helix::component::Download>,
	release_time: DateTime<Utc>,
}

pub async fn fetch(client: Client) -> Result<()> {
	tokio::try_join!(async { tokio::spawn(fetch_intermediary(client.clone())).await? })?;
	Ok(())
}

pub fn process(minecraft_index: &Index) -> Result<()> {
	process_intermediary(minecraft_index).with_context(|| "Failed to process intermediary")?;
	Ok(())
}

const FABRIC_META_BASE: &str = "https://meta.fabricmc.net/v2";
const FABRIC_MAVEN: &str = "https://maven.fabricmc.net";
const UNOBFUSCATED_INTERMEDIARY: &str = "/net/fabricmc/intermediary/0.0.0/intermediary-0.0.0.jar";

async fn fetch_intermediary(client: Client) -> Result<()> {
	let intermediary_base = Path::new("upstream/fabric/intermediary");
	fs::create_dir_all(intermediary_base)?;
	let versions: Vec<MappingVersion> = client
		.get(format!("{FABRIC_META_BASE}/versions/game/intermediary"))
		.send()
		.await?
		.json()
		.await?;
	futures::stream::iter(versions)
		.map(Ok)
		.try_for_each_concurrent(CONCURRENT_FETCH_LIMIT, async |version| {
			let file = intermediary_base.join(format!("{}.json", version.version));
			if file.exists() {
				return Ok(());
			}
			let url = format!(
				"{FABRIC_MAVEN}/net/fabricmc/intermediary/{0}/intermediary-{0}.jar",
				version.version,
			);
			let jar_response = client.head(&url).send().await?.error_for_status()?;
			let release_time = DateTime::parse_from_rfc2822(
				jar_response
					.headers()
					.get(LAST_MODIFIED)
					.ok_or_else(|| {
						anyhow!(
							"Intermediary for {} is missing Last-Modified!",
							version.version,
						)
					})?
					.to_str()?,
			)?
			.to_utc();
			let download = if jar_response.status() == StatusCode::FOUND {
				ensure!(
					jar_response
						.headers()
						.get(LOCATION)
						.with_context(|| format!(
							"Intermediary for {} has an unknown redirect",
							version.version
						))?
						.to_str()?
						== UNOBFUSCATED_INTERMEDIARY
				);
				None
			} else {
				ensure!(jar_response.status() == StatusCode::OK);
				let size = jar_response
					.headers()
					.get(CONTENT_LENGTH)
					.ok_or_else(|| {
						anyhow!(
							"Intermediary for {} is missing Content-Length!",
							version.version,
						)
					})?
					.to_str()?
					.parse()?;
				let sha256 = client
					.get(format!("{url}.sha256"))
					.send()
					.await?
					.error_for_status()?
					.text()
					.await?;
				Some(helix::component::Download {
					name: GradleSpecifier::new(
						String::from("net.fabricmc"),
						String::from("intermediary"),
						version.version,
					),
					url,
					size,
					hash: helix::component::Hash::SHA256(sha256),
				})
			};
			fs::write(
				file,
				serde_json::to_string_pretty(&IntermediaryCache {
					download,
					release_time,
				})?,
			)?;
			Ok(())
		})
		.await
}

fn process_intermediary(minecraft_index: &Index) -> Result<()> {
	let version_base = Path::new("upstream/fabric/intermediary");
	let out_base = Path::new("out/net.fabricmc.intermediary");
	fs::create_dir_all(out_base)?;

	let mut index: helix::index::Index = vec![];

	for file in fs::read_dir(version_base)? {
		let file = file?;
		let component = process_single_intermediary(&file, out_base)
			.with_context(|| format!("Failed to process {}", file.file_name().to_str().unwrap()))?;
		index.push(component.into());
	}

	// some files have the same modified time, the folder seems to have been copied from a different location
	// to still have a proper order, use the vanilla release time as a secondary source
	index.sort_by_key(|x| {
		cmp::Reverse((
			x.release_time,
			minecraft_index
				.iter()
				.find(|component| component.version == x.version)
				.map(|component| component.release_time),
		))
	});

	fs::write(
		out_base.join("index.json"),
		serde_json::to_string_pretty(&index)?,
	)?;
	Ok(())
}

fn process_single_intermediary(
	file: &fs::DirEntry,
	out_base: &Path,
) -> Result<helix::component::Component> {
	let cache: IntermediaryCache = serde_json::from_str(&fs::read_to_string(file.path())?)
		.with_context(|| format!("Failed to parse {}", file.file_name().to_str().unwrap()))?;
	let version = file
		.path()
		.file_stem()
		.unwrap()
		.to_str()
		.unwrap()
		.to_owned();
	let component = helix::component::Component {
		format_version: 1,
		id: String::from("net.fabricmc.intermediary"),
		version: version.clone(),
		requires: vec![helix::component::ComponentDependency {
			id: String::from("net.minecraft"),
			version: Some(version.clone()),
		}],
		traits: BTreeSet::new(),
		assets: None,
		conflicts: vec![],
		classpath: cache
			.download
			.as_ref()
			.map_or_default(|download| vec![download.name.clone().into()]),
		downloads: cache.download.iter().cloned().collect(),
		jarmods: vec![],
		game_jar: None,
		main_class: None,
		game_arguments: vec![],
		natives: vec![],
		release_time: cache.release_time,
	};
	fs::write(
		out_base.join(format!("{}.json", component.version)),
		serde_json::to_string_pretty(&component)?,
	)?;
	Ok(component)
}
