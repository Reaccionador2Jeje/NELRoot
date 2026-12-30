//! Build a small partial mirror. APT authenticates InRelease and the index
//! inside Debian. Host-side hashes catch download errors before packaging.
use super::*;
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read, Write},
};

const MIRROR: &str = "https://deb.debian.org/debian";
const INDEX: &str = "main/binary-arm64/Packages.gz";

fn download(
    client: &reqwest::blocking::Client,
    relative: &str,
    out: &Path,
    limit: u64,
    hash: Option<&str>,
) -> Result<()> {
    let response = client
        .get(format!("{MIRROR}/{relative}"))
        .send()?
        .error_for_status()?;
    if !response.status().is_success() {
        return Err(format!("unexpected HTTP status for {relative}").into());
    }
    fs::create_dir_all(out.parent().ok_or("missing parent")?)?;
    let mut file = fs::File::create_new(out)?;
    let mut input = response.take(limit + 1);
    let mut sha = Sha256::new();
    let mut buf = [0u8; 32768];
    let mut size = 0;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > limit {
            return Err(format!("{relative} exceeds size limit").into());
        }
        sha.update(&buf[..n]);
        file.write_all(&buf[..n])?;
    }
    if let Some(expected) = hash
        && format!("{:x}", sha.finalize()) != expected
    {
        return Err(format!("SHA256 mismatch for {relative}").into());
    }
    Ok(())
}

fn index_hash(release: &str) -> Result<&str> {
    release
        .lines()
        .find_map(|l| {
            let mut f = l.split_whitespace();
            let hash = f.next()?;
            f.next()?;
            (hash.len() == 64 && f.next() == Some(INDEX)).then_some(hash)
        })
        .ok_or_else(|| "missing ARM64 index checksum".into())
}

fn allowed_path(file: &str) -> bool {
    file.starts_with("pool/main/")
        && file.ends_with(".deb")
        && file.split('/').all(|s| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-+~".contains(&b))
        })
}

fn collect(mut input: impl BufRead, packages: &[String]) -> Result<Vec<(String, String)>> {
    let mut wanted: BTreeSet<_> = packages.iter().map(String::as_str).collect();
    let mut list = Vec::new();
    let mut line = String::new();
    let (mut name, mut path, mut hash) = (String::new(), String::new(), String::new());
    while !wanted.is_empty() {
        line.clear();
        let n = input.read_line(&mut line)?;
        let s = line.trim_end();
        if let Some(x) = s.strip_prefix("Package: ") {
            name = x.into()
        } else if let Some(x) = s.strip_prefix("Filename: ") {
            path = x.into()
        } else if let Some(x) = s.strip_prefix("SHA256: ") {
            hash = x.into()
        } else if s.is_empty() {
            if wanted.remove(name.as_str()) {
                if !allowed_path(&path)
                    || hash.len() != 64
                    || !hash.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err(format!("invalid package record: {name}").into());
                }
                list.push((path.clone(), hash.clone()));
            }
            name.clear();
            path.clear();
            hash.clear();
        }
        if n == 0 {
            break;
        }
    }
    if !wanted.is_empty() {
        return Err(format!("not in trixie main ARM64: {wanted:?}").into());
    }
    Ok(list)
}

pub(super) fn build(output: &Path, packages: &[String]) -> Result<()> {
    if output.try_exists()? || packages.is_empty() {
        return Err("provide a new ISO path and at least one package".into());
    }
    check("xorriso", "-version")?;
    let parent = output.parent().unwrap_or(Path::new("."));
    let work = parent.join(format!(".nelroot-disc-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&work)?;
    let result = (|| -> Result<()> {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(900))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let mirror = work.join("mirror");
        let dist = mirror.join("dists/trixie");
        let release = dist.join("InRelease");
        download(&client, "dists/trixie/InRelease", &release, 4 << 20, None)?;
        let metadata = fs::read_to_string(release)?;
        let index = dist.join(INDEX);
        download(
            &client,
            &format!("dists/trixie/{INDEX}"),
            &index,
            64 << 20,
            Some(index_hash(&metadata)?),
        )?;
        let input = flate2::read::GzDecoder::new(fs::File::open(index)?).take(512 << 20);
        for (path, sha) in collect(BufReader::new(input), packages)? {
            eprintln!("Fetching {path}");
            download(&client, &path, &mirror.join(&path), 512 << 20, Some(&sha))?;
        }
        checked(Command::new("xorriso").current_dir(&work).args([
            "-as",
            "mkisofs",
            "-quiet",
            "-V",
            "PACKAGES",
            "-J",
            "-r",
            "-o",
            "packages.iso",
            "mirror",
        ]))?;
        fs::hard_link(work.join("packages.iso"), output)?;
        Ok(())
    })();
    if let Err(e) = fs::remove_dir_all(&work) {
        eprintln!("could not remove {}: {e}", work.display())
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selects_only_named_packages_and_rejects_traversal() {
        let data = format!(
            "Package: foo\nFilename: pool/main/f/foo/foo_arm64.deb\nSHA256: {}\n\n",
            "a".repeat(64)
        );
        assert_eq!(collect(data.as_bytes(), &["foo".into()]).unwrap().len(), 1);
        assert!(collect(data.as_bytes(), &["bar".into()]).is_err());
        assert!(!allowed_path("pool/main/../../oops.deb"));
        assert!(!allowed_path("pool/main/%2f.deb"));
    }
    #[test]
    fn selects_sha256_only() {
        let hash = "f".repeat(64);
        let data = format!(" abc 23 {INDEX}\n {hash} 23 {INDEX}\n");
        assert_eq!(index_hash(&data).unwrap(), hash);
    }
}
