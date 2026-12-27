//! Apple's DTD check, and the one explicit hand-off to a running Final Cut Pro.
use super::text::{file_url, xml};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const APPS: [&str; 2] = ["Final Cut Pro", "Final Cut Pro Trial"];

fn app() -> Option<(&'static str, PathBuf)> {
    APPS.iter().map(|n| (*n, PathBuf::from(format!("/Applications/{n}.app")))).find(|(_, p)| p.is_dir())
}

/// Ok(line for the receipt). Errors only when the DTD is there and the document breaks it.
pub fn validate(doc: &Path, version: &str, scratch: &Path) -> Result<String> {
    let file = format!("FCPXMLv{}.dtd", version.replace('.', "_"));
    let dtd = app().map(|(_, p)| p.join("Contents/Frameworks/Interchange.framework/Versions/A/Resources").join(&file));
    let Some(dtd) = dtd.filter(|d| d.is_file()) else {
        return Ok(format!("{version} DTD not checked: Final Cut Pro's {file} was not found"));
    };
    // xmllint reads the DTD argument as a URI, so use a copy on a path without spaces.
    let copy = scratch.join(&file);
    std::fs::copy(&dtd, &copy)?;
    let out = Command::new("xmllint").current_dir(scratch).args(["--noout", "--nonet", "--dtdvalid", &file]).arg(doc).stdin(Stdio::null()).output();
    let _ = std::fs::remove_file(&copy);
    match out {
        Err(_) => Ok(format!("{version} DTD not checked: xmllint is not available")),
        Ok(o) if o.status.success() => Ok(format!("valid against Apple's {file} (xmllint); not import-tested")),
        Ok(o) => bail!("the FCPXML fails Apple's {file}: {}", String::from_utf8_lossy(&o.stderr).lines().take(4).collect::<Vec<_>>().join(" / ")),
    }
}

/// The document with the library it should land in, as the first child of <fcpxml>.
pub fn with_library(doc: &str, library: &Path) -> Result<String> {
    let open = doc.find("<fcpxml").context("not an FCPXML document")?;
    let at = open + doc[open..].find('>').context("not an FCPXML document")? + 1;
    if doc.contains("<import-options") {
        return Ok(doc.to_string());
    }
    let url = file_url(Path::new(library.to_string_lossy().trim_end_matches('/')));
    Ok(format!("{}\n  <import-options>\n    <option key=\"library location\" value=\"{}\"/>\n  </import-options>{}", &doc[..at], xml(&url), &doc[at..]))
}

fn open_libraries(name: &str) -> Vec<PathBuf> {
    let running = Command::new("pgrep").args(["-x", name]).stdout(Stdio::null()).status().is_ok_and(|s| s.success());
    if !running {
        return vec![];
    }
    let script = format!("set out to \"\"\nwith timeout of 20 seconds\ntell application \"{name}\"\nrepeat with lib in libraries\ntry\nset out to out & (POSIX path of ((file of lib) as text)) & linefeed\nend try\nend repeat\nend tell\nend timeout\nreturn out");
    let out = Command::new("osascript").args(["-e", &script]).stdin(Stdio::null()).output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.trim().is_empty()).map(PathBuf::from).collect(),
        _ => vec![],
    }
}

/// Opens the document in Final Cut Pro. Delivery is reported; import is never claimed.
pub fn send(fcpxml: &Path) -> Result<String> {
    let doc = std::fs::canonicalize(fcpxml).with_context(|| format!("no file at {}", fcpxml.display()))?;
    if doc.extension().and_then(|e| e.to_str()) != Some("fcpxml") {
        bail!("only a .fcpxml file can be sent to Final Cut Pro");
    }
    let Some((name, _)) = app() else { bail!("Final Cut Pro is not installed in /Applications") };
    let libraries = open_libraries(name);
    let (send, said) = match libraries.as_slice() {
        [one] => {
            // A fresh file beside the original; the delivery itself is never rewritten.
            let text = with_library(&std::fs::read_to_string(&doc)?, one)?;
            let copy = std::env::temp_dir().join(format!("vs-send-{}-{}.fcpxml", std::process::id(), crate::store::now()));
            std::fs::write(&copy, text)?;
            (copy, format!("Sent to {name} for library {}. Import not verified: check that the project appeared.", one.display()))
        }
        _ => (doc.clone(), format!("Opened in {name} without a target library ({} open libraries seen). It may ask which library, or import nothing; if so use File > Import > XML on {}.", libraries.len(), doc.display())),
    };
    let status = Command::new("open").args(["-a", name]).arg(&send).stdin(Stdio::null()).status().context("could not run open")?;
    if !status.success() {
        bail!("macOS could not open the file in {name}");
    }
    Ok(said)
}
