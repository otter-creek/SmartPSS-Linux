//! Parsers for Dahua HTTP CGI `key=value` and indexed table responses.

use std::collections::BTreeMap;

/// Parse flat `key=value` lines (e.g. `magicBox.cgi` or `mediaFileFind.cgi?action=factory.create`).
pub fn parse_flat_kv(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.is_empty() || line.eq_ignore_ascii_case("OK") {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

/// Parse indexed Dahua table lines like `{prefix}[{idx}].{field}={value}`.
///
/// Preserves nested array keys such as `MainFormat[0].Video.Compression` or `Flags[0]`.
pub fn parse_indexed_table(text: &str, prefix: &str) -> BTreeMap<usize, BTreeMap<String, String>> {
    let mut rows: BTreeMap<usize, BTreeMap<String, String>> = BTreeMap::new();
    let needle = format!("{prefix}[");

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        let Some(after_prefix) = line.strip_prefix(&needle) else {
            continue;
        };
        let Some((idx_str, rest)) = after_prefix.split_once("].") else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        let Some((field, value)) = rest.split_once('=') else {
            continue;
        };
        rows.entry(idx)
            .or_default()
            .insert(field.trim().to_string(), value.trim().to_string());
    }

    rows
}

/// Collect ordered items from indexed sub-fields like `Flags[0]`, `Flags[1]`.
pub fn collect_indexed_list(fields: &BTreeMap<String, String>, field_prefix: &str) -> Vec<String> {
    let needle = format!("{field_prefix}[");
    let mut indexed: Vec<(usize, String)> = fields
        .iter()
        .filter_map(|(k, v)| {
            let after = k.strip_prefix(&needle)?;
            let idx_str = after.strip_suffix(']')?;
            let idx = idx_str.parse::<usize>().ok()?;
            if v.is_empty() {
                None
            } else {
                Some((idx, v.clone()))
            }
        })
        .collect();
    indexed.sort_by_key(|(idx, _)| *idx);
    indexed.into_iter().map(|(_, v)| v).collect()
}

/// Parse an integer byte/counter string that Dahua sometimes emits with `.000000` decimals.
pub fn parse_dahua_u64(value: &str) -> Option<u64> {
    let s = value.trim();
    if let Ok(v) = s.parse::<u64>() {
        return Some(v);
    }
    let f = s.parse::<f64>().ok()?;
    if f.is_finite() && f >= 0.0 {
        Some(f as u64)
    } else {
        None
    }
}

/// Parse a Dahua boolean (`true`/`false`/`1`/`0`).
pub fn parse_dahua_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_channel_title_and_encode_tables() {
        let title_resp = "\
table.ChannelTitle[0].Name=Front Driveway\r\n\
table.ChannelTitle[1].Name=Backyard\r\n";
        let titles = parse_indexed_table(title_resp, "table.ChannelTitle");
        assert_eq!(titles.len(), 2);
        assert_eq!(titles[&0]["Name"], "Front Driveway");
        assert_eq!(titles[&1]["Name"], "Backyard");

        let encode_resp = "\
table.Encode[0].MainFormat[0].Video.Compression=H.265\r\n\
table.Encode[0].MainFormat[0].Video.Width=2560\r\n\
table.Encode[0].MainFormat[0].Video.Height=1440\r\n\
table.Encode[0].MainFormat[0].Video.FPS=20\r\n\
table.Encode[0].MainFormat[0].Video.BitRate=4096\r\n\
table.Encode[0].MainFormat[0].AudioEnable=true\r\n\
table.Encode[0].MainFormat[0].Audio.Compression=G.711A\r\n\
table.Encode[0].ExtraFormat[0].Video.Compression=H.264\r\n\
table.Encode[0].ExtraFormat[0].Video.resolution=704x576\r\n";
        let enc = parse_indexed_table(encode_resp, "table.Encode");
        assert_eq!(enc[&0]["MainFormat[0].Video.Compression"], "H.265");
        assert_eq!(enc[&0]["ExtraFormat[0].Video.resolution"], "704x576");
    }

    #[test]
    fn parses_storage_and_media_file_find_responses() {
        let storage_resp = "\
list.info[0].Name=/dev/sda\r\n\
list.info[0].Detail[0].Path=/mnt/dvr/sda0\r\n\
list.info[0].Detail[0].TotalBytes=2000398934016.000000\r\n\
list.info[0].Detail[0].UsedBytes=1500000000000.000000\r\n\
list.info[0].State=Normal\r\n";
        let drives = parse_indexed_table(storage_resp, "list.info");
        assert_eq!(
            parse_dahua_u64(&drives[&0]["Detail[0].TotalBytes"]),
            Some(2_000_398_934_016)
        );

        let find_resp = "\
found=2\r\n\
items[0].Channel=0\r\n\
items[0].StartTime=2026-11-23 08:00:00\r\n\
items[0].EndTime=2026-11-23 09:00:00\r\n\
items[0].FilePath=/mnt/dvr/2026-11-23/001/dav/08/08.00.00-09.00.00[R][0@0][0].dav\r\n\
items[0].Length=104857600\r\n\
items[0].Type=dav\r\n\
items[0].VideoStream=Main\r\n\
items[0].Flags[0]=Timing\r\n\
items[1].Channel=0\r\n\
items[1].StartTime=2026-11-23 09:05:10\r\n\
items[1].EndTime=2026-11-23 09:06:00\r\n\
items[1].FilePath=/mnt/dvr/2026-11-23/001/dav/09/09.05.10-09.06.00[M][0@0][0].dav\r\n\
items[1].Flags[0]=Event\r\n\
items[1].Events[0]=VideoMotion\r\n";
        let flat = parse_flat_kv(find_resp);
        assert_eq!(flat["found"], "2");
        let items = parse_indexed_table(find_resp, "items");
        assert_eq!(collect_indexed_list(&items[&0], "Flags"), vec!["Timing"]);
        assert_eq!(collect_indexed_list(&items[&1], "Flags"), vec!["Event"]);
        assert_eq!(
            collect_indexed_list(&items[&1], "Events"),
            vec!["VideoMotion"]
        );
    }
}
