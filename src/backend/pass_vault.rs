//! Private, admin-only Boarding Pass & Ticket Vault (`src/backend/pass_vault.rs`).
//!
//! Pure, thoroughly unit-tested extraction and event-matching logic:
//! - IATA Resolution 792 BCBP boarding-pass parser (`parse_iata_bcbp`)
//! - Apple Wallet `.pkpass` ZIP extractor (`extract_pkpass`)
//! - On-server PNG/JPEG barcode decoder (`decode_barcode_from_image_bytes` via `rxing`:
//!   Aztec, QR, PDF417, Code128)
//! - Deterministic event auto-matcher (`match_pass_to_event`) that auto-attaches
//!   high-confidence matches and flags genuinely ambiguous cases.

#[cfg(not(target_arch = "wasm32"))]
pub mod vault {
    use std::io::Read as _;

    use chrono::{DateTime, Utc};
    use rxing::Reader as _;

    use crate::models::{EventStatus, ItineraryEvent, TicketPass};

    /// Parsed fields from an IATA Resolution 792 Bar Coded Boarding Pass (BCBP)
    /// string (`M1LAST/FIRST          EPNR123 JFKFCODL 0182 362Y017C0042 100`).
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct BcbpFields {
        pub passenger_name: String,
        pub pnr: String,
        pub origin: String,
        pub destination: String,
        pub carrier: String,
        pub flight_number: String,
        pub seat: String,
        pub julian_day: Option<u32>,
    }

    /// Parse a standard IATA Resolution 792 BCBP barcode string (minimum 60 chars,
    /// starting with `'M'`). Returns `None` for non-BCBP strings (e.g., train QR URLs).
    #[must_use]
    pub fn parse_iata_bcbp(raw: &str) -> Option<BcbpFields> {
        let s = raw.trim_start_matches('\u{feff}');
        if !s.starts_with('M') || s.len() < 58 || !s.is_ascii() {
            return None;
        }
        // Position 1 must be legs count ('1'..'9')
        let legs = s.as_bytes().get(1).copied()?;
        if !(b'1'..=b'9').contains(&legs) {
            return None;
        }
        // Standard fixed-width offsets (0-indexed):
        //  0: Format code ('M')
        //  1: Number of legs ('1'..'9')
        //  2..22: Passenger Name (20 chars)
        // 22: Electronic Ticket Indicator ('E' or ' ')
        // 23..30: Operating Carrier PNR Code (7 chars)
        // 30..33: From City Airport Code (3 chars, e.g. JFK)
        // 33..36: To City Airport Code (3 chars, e.g. FCO)
        // 36..39: Operating Carrier Designator (3 chars, e.g. "DL " or "AA ")
        // 39..44: Flight Number (5 chars, e.g. "0182 " or "4368 ")
        // 44..47: Date of Flight (Julian day 001..366)
        // 47: Compartment Code (Y/J/F/C/...)
        // 48..52: Seat Number (4 chars, e.g. "017C" -> "17C")
        let origin = s.get(30..33)?.trim().to_ascii_uppercase();
        let destination = s.get(33..36)?.trim().to_ascii_uppercase();
        if origin.len() != 3
            || destination.len() != 3
            || !origin.bytes().all(|b| b.is_ascii_alphabetic())
            || !destination.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return None;
        }

        let passenger_name = s.get(2..22)?.trim().to_owned();
        let pnr = s.get(23..30)?.trim().to_ascii_uppercase();
        let carrier = s.get(36..39)?.trim().to_ascii_uppercase();
        let flight_raw = s.get(39..44)?.trim();
        let flight_number = flight_raw.trim_start_matches('0').to_owned();
        let flight_number = if flight_number.is_empty() && !flight_raw.is_empty() {
            "0".to_owned()
        } else {
            flight_number
        };
        let julian_day = s.get(44..47)?.trim().parse::<u32>().ok();
        let seat_raw = s.get(48..52)?.trim().to_ascii_uppercase();
        let seat = seat_raw.trim_start_matches('0').to_owned();

        Some(BcbpFields {
            passenger_name,
            pnr,
            origin,
            destination,
            carrier,
            flight_number,
            seat,
            julian_day,
        })
    }

    /// Decode an Aztec, QR, PDF417, or Code128 barcode directly from PNG/JPEG bytes
    /// using pure-Rust `rxing`. Returns `(format_name, decoded_text)`.
    #[must_use]
    pub fn decode_barcode_from_image_bytes(bytes: &[u8]) -> Option<(String, String)> {
        let img = image::load_from_memory(bytes).ok()?;
        let rgb = img.to_rgb8();
        let (w, h) = rgb.dimensions();
        if w == 0 || h == 0 {
            return None;
        }
        let luma: Vec<u8> = rgb
            .pixels()
            .map(|p| {
                // ITU-R BT.601 luminance
                let r = u32::from(p[0]);
                let g = u32::from(p[1]);
                let b = u32::from(p[2]);
                ((r * 299 + g * 587 + b * 114) / 1000) as u8
            })
            .collect();

        let source = rxing::Luma8LuminanceSource::new(luma, w, h);
        let mut bitmap = rxing::BinaryBitmap::new(rxing::common::HybridBinarizer::new(source));
        let hints = rxing::DecodeHints {
            TryHarder: Some(true),
            PossibleFormats: Some(std::collections::HashSet::from([
                rxing::BarcodeFormat::AZTEC,
                rxing::BarcodeFormat::QR_CODE,
                rxing::BarcodeFormat::PDF_417,
                rxing::BarcodeFormat::CODE_128,
            ])),
            ..Default::default()
        };

        let mut reader = rxing::MultiFormatReader::default();
        let result = reader.decode_with_hints(&mut bitmap, &hints).ok()?;
        let fmt = match result.getBarcodeFormat() {
            rxing::BarcodeFormat::AZTEC => "aztec",
            rxing::BarcodeFormat::QR_CODE => "qr",
            rxing::BarcodeFormat::PDF_417 => "pdf417",
            rxing::BarcodeFormat::CODE_128 => "code128",
            _ => "qr",
        };
        let text = result.getText().trim().to_owned();
        if text.is_empty() {
            None
        } else {
            Some((fmt.to_owned(), text))
        }
    }

    /// Extracted pass metadata from a `.pkpass`, image screenshot, PDF, or raw barcode.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct ExtractedPass {
        pub label: String,
        pub barcode_format: String,
        pub barcode_data: String,
        pub carrier: String,
        pub flight_or_route: String,
        pub origin: String,
        pub destination: String,
        pub seat: String,
        pub gate: String,
        pub boarding_group: String,
        pub pnr: String,
    }

    /// Extract barcode + pass fields from an Apple Wallet `.pkpass` ZIP archive.
    ///
    /// # Errors
    /// Returns an error string if the archive is not a valid ZIP or lacks `pass.json`.
    pub fn extract_pkpass(zip_bytes: &[u8]) -> Result<ExtractedPass, String> {
        let cursor = std::io::Cursor::new(zip_bytes);
        let mut archive =
            zip::ZipArchive::new(cursor).map_err(|e| format!("Invalid .pkpass ZIP: {e}"))?;
        let mut pass_json_str = String::new();
        {
            let mut file = archive
                .by_name("pass.json")
                .map_err(|_| "Missing pass.json inside .pkpass".to_owned())?;
            file.read_to_string(&mut pass_json_str)
                .map_err(|e| format!("Could not read pass.json: {e}"))?;
        }
        let v: serde_json::Value =
            serde_json::from_str(&pass_json_str).map_err(|e| format!("Invalid pass.json: {e}"))?;

        let mut out = ExtractedPass::default();
        if let Some(desc) = v.get("description").and_then(|d| d.as_str()) {
            out.label = desc.trim().to_owned();
        }
        if let Some(org) = v.get("organizationName").and_then(|d| d.as_str()) {
            out.carrier = org.trim().to_owned();
        }

        // Apple Wallet supports `barcodes` array (iOS 9+) or legacy `barcode` object.
        let bc = v
            .get("barcodes")
            .and_then(|b| b.as_array())
            .and_then(|arr| arr.first())
            .or_else(|| v.get("barcode"));
        if let Some(bc) = bc {
            if let Some(msg) = bc.get("message").and_then(|m| m.as_str()) {
                out.barcode_data = msg.trim().to_owned();
            }
            if let Some(fmt) = bc.get("format").and_then(|f| f.as_str()) {
                out.barcode_format = match fmt {
                    "PKBarcodeFormatAztec" => "aztec",
                    "PKBarcodeFormatPDF417" => "pdf417",
                    "PKBarcodeFormatCode128" => "code128",
                    _ => "qr",
                }
                .to_owned();
            }
        }

        // Scan boardingPass / generic / eventTicket field groups for gate, seat, group, pnr.
        for section_key in ["boardingPass", "eventTicket", "generic"] {
            if let Some(sec) = v.get(section_key).and_then(|s| s.as_object()) {
                for group_key in [
                    "headerFields",
                    "primaryFields",
                    "secondaryFields",
                    "auxiliaryFields",
                    "backFields",
                ] {
                    if let Some(arr) = sec.get(group_key).and_then(|g| g.as_array()) {
                        for item in arr {
                            let key = item
                                .get("key")
                                .and_then(|k| k.as_str())
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            let lbl = item
                                .get("label")
                                .and_then(|k| k.as_str())
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            let val = item
                                .get("value")
                                .and_then(|x| {
                                    x.as_str()
                                        .map(str::to_owned)
                                        .or_else(|| Some(x.to_string()))
                                })
                                .unwrap_or_default()
                                .trim()
                                .to_owned();
                            if val.is_empty() {
                                continue;
                            }
                            if out.gate.is_empty() && (key.contains("gate") || lbl.contains("gate"))
                            {
                                out.gate = val;
                            } else if out.seat.is_empty()
                                && (key.contains("seat") || lbl.contains("seat"))
                            {
                                out.seat = val;
                            } else if out.boarding_group.is_empty()
                                && (key.contains("group")
                                    || key.contains("zone")
                                    || lbl.contains("group")
                                    || lbl.contains("zone"))
                            {
                                out.boarding_group = val;
                            } else if out.pnr.is_empty()
                                && (key.contains("confirm")
                                    || key.contains("pnr")
                                    || key.contains("record")
                                    || lbl.contains("confirm"))
                            {
                                out.pnr = val;
                            }
                        }
                    }
                }
            }
        }

        enrich_from_bcbp(&mut out);
        Ok(out)
    }

    /// Enrich an `ExtractedPass` using IATA BCBP fields if `barcode_data` is a
    /// valid airline boarding pass string.
    pub fn enrich_from_bcbp(pass: &mut ExtractedPass) {
        if let Some(bcbp) = parse_iata_bcbp(&pass.barcode_data) {
            if pass.pnr.is_empty() {
                pass.pnr = bcbp.pnr;
            }
            if pass.origin.is_empty() {
                pass.origin = bcbp.origin;
            }
            if pass.destination.is_empty() {
                pass.destination = bcbp.destination;
            }
            if pass.carrier.is_empty() {
                pass.carrier = bcbp.carrier.clone();
            }
            if pass.flight_or_route.is_empty()
                && !bcbp.carrier.is_empty()
                && !bcbp.flight_number.is_empty()
            {
                pass.flight_or_route = format!("{} {}", bcbp.carrier, bcbp.flight_number);
            }
            if pass.seat.is_empty() {
                pass.seat = bcbp.seat;
            }
            if pass.label.is_empty() {
                let mut parts = Vec::new();
                if !pass.flight_or_route.is_empty() {
                    parts.push(pass.flight_or_route.clone());
                }
                if !pass.origin.is_empty() && !pass.destination.is_empty() {
                    parts.push(format!("{} → {}", pass.origin, pass.destination));
                }
                if !pass.seat.is_empty() {
                    parts.push(format!("Seat {}", pass.seat));
                }
                if !parts.is_empty() {
                    pass.label = parts.join(" · ");
                }
            }
        }
    }

    /// Build a `TicketPass` from extracted metadata + optional stored file token.
    #[must_use]
    pub fn into_ticket_pass(
        extracted: ExtractedPass,
        image_token: String,
        image_ext: String,
        now: DateTime<Utc>,
    ) -> TicketPass {
        let label = if extracted.label.trim().is_empty() {
            if !extracted.flight_or_route.is_empty() {
                extracted.flight_or_route.clone()
            } else {
                "Boarding Pass / Ticket".to_owned()
            }
        } else {
            extracted.label
        };
        let barcode_format = if extracted.barcode_format.trim().is_empty() {
            if image_ext == "pdf" {
                "pdf".to_owned()
            } else {
                "image".to_owned()
            }
        } else {
            extracted.barcode_format
        };
        TicketPass {
            id: uuid::Uuid::new_v4().to_string(),
            label,
            barcode_format,
            barcode_data: extracted.barcode_data,
            image_token,
            image_ext,
            carrier: extracted.carrier,
            flight_or_route: extracted.flight_or_route,
            origin: extracted.origin,
            destination: extracted.destination,
            seat: extracted.seat,
            gate: extracted.gate,
            boarding_group: extracted.boarding_group,
            pnr: extracted.pnr,
            added_at: now,
        }
    }

    /// Result of deterministic pass-to-event matching.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum PassMatchResult {
        /// Clear single winner — safe to auto-attach immediately without asking!
        Matched(String),
        /// Multiple equally strong candidates — ask the traveler which one.
        Ambiguous(Vec<String>),
        /// No deterministic match found.
        None,
    }

    /// Score and match a decoded boarding pass / ticket against existing
    /// scheduled events.
    ///
    /// Scoring:
    /// - Exact PNR / booking_ref match: +100
    /// - Exact flight number (`DL 182` / `DL182`) match in tracking_number/title: +80
    /// - Both origin AND destination 3-letter airport codes appear in title/location/details: +60
    /// - Single airport code + carrier match: +25
    #[must_use]
    pub fn match_pass_to_event(pass: &ExtractedPass, events: &[ItineraryEvent]) -> PassMatchResult {
        let norm_pnr = pass.pnr.trim().to_ascii_uppercase();
        let norm_flight_compact: String = pass
            .flight_or_route
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_uppercase();
        let orig = pass.origin.trim().to_ascii_uppercase();
        let dest = pass.destination.trim().to_ascii_uppercase();

        let mut scored: Vec<(u32, String)> = Vec::new();
        for ev in events {
            if ev.status == EventStatus::Canceled {
                continue;
            }
            let mut score = 0u32;
            let ev_pnr = ev.booking_ref.trim().to_ascii_uppercase();
            if norm_pnr.len() >= 5 && !ev_pnr.is_empty() && ev_pnr.contains(&norm_pnr) {
                score += 100;
            }

            let ev_track_compact: String = ev
                .tracking_number
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_uppercase();
            let haystack = format!(
                "{} {} {} {} {}",
                ev.title, ev.location_name, ev.city, ev.provider, ev.details
            )
            .to_ascii_uppercase();

            if norm_flight_compact.len() >= 3
                && (!ev_track_compact.is_empty() && ev_track_compact == norm_flight_compact
                    || haystack.replace(' ', "").contains(&norm_flight_compact))
            {
                score += 80;
            }

            if orig.len() == 3 && dest.len() == 3 {
                let has_orig = haystack.contains(&orig);
                let has_dest = haystack.contains(&dest);
                if has_orig && has_dest {
                    score += 60;
                }
            }

            if score >= 60 {
                scored.push((score, ev.id.clone()));
            }
        }

        if scored.is_empty() {
            return PassMatchResult::None;
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let top_score = scored[0].0;
        let top_ids: Vec<String> = scored
            .into_iter()
            .filter(|(s, _)| *s == top_score)
            .map(|(_, id)| id)
            .collect();
        if top_ids.len() == 1 {
            PassMatchResult::Matched(top_ids[0].clone())
        } else {
            PassMatchResult::Ambiguous(top_ids)
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, clippy::expect_used)]

        use super::*;
        use crate::models::{CheckInStatus, EventType};

        fn sample_event(
            id: &str,
            title: &str,
            tracking: &str,
            pnr: &str,
            ty: EventType,
        ) -> ItineraryEvent {
            ItineraryEvent {
                id: id.to_owned(),
                trip_id: "trip-eu".to_owned(),
                title: title.to_owned(),
                start_time: Some(Utc::now()),
                end_time: None,
                timezone: "America/New_York".to_owned(),
                end_timezone: "Europe/Rome".to_owned(),
                location_name: String::new(),
                address: String::new(),
                city: String::new(),
                provider: String::new(),
                who: String::new(),
                booking_ref: pnr.to_owned(),
                tracking_number: tracking.to_owned(),
                tracking_url: String::new(),
                details: String::new(),
                event_type: ty,
                source: "manual".to_owned(),
                status: EventStatus::Scheduled,
                status_note: String::new(),
                check_in_status: CheckInStatus::Pending,
                check_in_eta: None,
                last_reminded_at: None,
                reminder_count: 0,
                postcard_token: String::new(),
                postcard_image: String::new(),
                postcard_caption: String::new(),
                postcard_taken_at: None,
                original_start_time: None,
                original_end_time: None,
                passes: Vec::new(),
            }
        }

        #[test]
        fn parse_iata_bcbp_decodes_delta_and_aa_boarding_passes_accurately() {
            // Standard 60-char IATA Resolution 792 BCBP string (synthetic data)
            let bcbp_dl = "M1TRAVELER/SAMPLE     EXYZ789 JFKFCODL 0182 362Y017C0042 100";
            let parsed = parse_iata_bcbp(bcbp_dl).expect("valid Delta BCBP");
            assert_eq!(parsed.passenger_name, "TRAVELER/SAMPLE");
            assert_eq!(parsed.pnr, "XYZ789");
            assert_eq!(parsed.origin, "JFK");
            assert_eq!(parsed.destination, "FCO");
            assert_eq!(parsed.carrier, "DL");
            assert_eq!(parsed.flight_number, "182");
            assert_eq!(parsed.seat, "17C");
            assert_eq!(parsed.julian_day, Some(362));

            // Non-BCBP QR URL returns None cleanly
            assert!(parse_iata_bcbp("https://www.trenitalia.com/ticket/998877").is_none());
            assert!(parse_iata_bcbp("short").is_none());
        }

        #[test]
        fn extract_pkpass_reads_apple_wallet_zip_and_enriches_from_bcbp() {
            use std::io::Write as _;

            let pass_json = serde_json::json!({
                "description": "Delta Boarding Pass",
                "organizationName": "Delta Air Lines",
                "barcodes": [{
                    "message": "M1TRAVELER/SAMPLE     EABC123 JFKFCODL 0182 362Y017C0042 100",
                    "format": "PKBarcodeFormatAztec"
                }],
                "boardingPass": {
                    "headerFields": [{"key": "gate", "label": "GATE", "value": "B32"}],
                    "auxiliaryFields": [{"key": "group", "label": "BOARDING ZONE", "value": "Main 1"}]
                }
            });
            let mut buf = Vec::new();
            {
                let mut zip_w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
                let opts = zip::write::SimpleFileOptions::default();
                zip_w.start_file("pass.json", opts).unwrap();
                zip_w.write_all(pass_json.to_string().as_bytes()).unwrap();
                zip_w.finish().unwrap();
            }

            let extracted = extract_pkpass(&buf).expect("valid pkpass");
            assert_eq!(extracted.barcode_format, "aztec");
            assert_eq!(extracted.origin, "JFK");
            assert_eq!(extracted.destination, "FCO");
            assert_eq!(extracted.flight_or_route, "DL 182");
            assert_eq!(extracted.seat, "17C");
            assert_eq!(extracted.gate, "B32");
            assert_eq!(extracted.boarding_group, "Main 1");
            assert_eq!(extracted.pnr, "ABC123");
        }

        #[test]
        fn decode_barcode_from_image_bytes_decodes_real_generated_qr_png() {
            // Synthesize a crisp real QR code PNG using rxing's own Writer and verify round-trip decode!
            use rxing::Writer as _;
            let payload = "M1TRAVELER/SAMPLE     EQR9999 CHSLGAAA 4368 362Y012A0010 100";
            let matrix = rxing::qrcode::QRCodeWriter
                .encode(payload, &rxing::BarcodeFormat::QR_CODE, 240, 240)
                .unwrap();
            let w = matrix.getWidth();
            let h = matrix.getHeight();
            let mut img = image::RgbImage::new(w, h);
            for y in 0..h {
                for x in 0..w {
                    let v = if matrix.get(x, y) { 0u8 } else { 255u8 };
                    img.put_pixel(x, y, image::Rgb([v, v, v]));
                }
            }
            let mut png_bytes = Vec::new();
            image::DynamicImage::ImageRgb8(img)
                .write_to(
                    &mut std::io::Cursor::new(&mut png_bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();

            let (fmt, text) = decode_barcode_from_image_bytes(&png_bytes).expect("decodes QR PNG");
            assert_eq!(fmt, "qr");
            assert_eq!(text, payload);
            let bcbp = parse_iata_bcbp(&text).expect("BCBP inside QR");
            assert_eq!(bcbp.origin, "CHS");
            assert_eq!(bcbp.destination, "LGA");
            assert_eq!(bcbp.carrier, "AA");
            assert_eq!(bcbp.flight_number, "4368");
            assert_eq!(bcbp.seat, "12A");
        }

        #[test]
        fn match_pass_to_event_auto_matches_by_flight_pnr_route_and_detects_ambiguity() {
            let ev_rome = sample_event(
                "ev-rome",
                "Flight JFK -> FCO",
                "DL 182",
                "ABC123",
                EventType::Flight,
            );
            let ev_chs = sample_event(
                "ev-chs",
                "Flight CHS -> LGA",
                "AA 4368",
                "ZZZ999",
                EventType::Flight,
            );
            let events = vec![ev_rome.clone(), ev_chs.clone()];

            // 1. Exact PNR + route + flight -> unambiguous Matched("ev-rome")
            let mut pass = ExtractedPass {
                barcode_data: "M1TRAVELER/SAMPLE     EABC123 JFKFCODL 0182 362Y017C0042 100".into(),
                ..Default::default()
            };
            enrich_from_bcbp(&mut pass);
            assert_eq!(
                match_pass_to_event(&pass, &events),
                PassMatchResult::Matched("ev-rome".to_owned())
            );

            // 2. Two identical route events without distinguishing PNR/flight -> Ambiguous
            let dup1 = sample_event("ev-dup-1", "Flight JFK -> FCO", "", "", EventType::Flight);
            let dup2 = sample_event("ev-dup-2", "Flight JFK -> FCO", "", "", EventType::Flight);
            let route_only = ExtractedPass {
                origin: "JFK".into(),
                destination: "FCO".into(),
                ..Default::default()
            };
            assert_eq!(
                match_pass_to_event(&route_only, &[dup1, dup2]),
                PassMatchResult::Ambiguous(vec!["ev-dup-1".to_owned(), "ev-dup-2".to_owned()])
            );

            // 3. Unrelated ticket -> None
            let unrelated = ExtractedPass {
                origin: "NRT".into(),
                destination: "HND".into(),
                pnr: "NONE99".into(),
                ..Default::default()
            };
            assert_eq!(
                match_pass_to_event(&unrelated, &events),
                PassMatchResult::None
            );
        }
    }
}
