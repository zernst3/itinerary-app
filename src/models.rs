use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Category of itinerary item — covers transportation (plane, train, car,
/// general transit), room & board (accommodation, dining), and experiences.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EventType {
    Flight,
    Train,
    Car,
    Transit,
    Accommodation,
    Dining,
    Experience,
    Activity,
}

impl EventType {
    pub const ALL: [Self; 8] = [
        Self::Flight,
        Self::Train,
        Self::Car,
        Self::Transit,
        Self::Accommodation,
        Self::Dining,
        Self::Experience,
        Self::Activity,
    ];

    #[must_use]
    pub fn from_wire(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "flight" | "plane" | "air" => Self::Flight,
            "train" | "rail" => Self::Train,
            "car" | "rental" | "drive" | "driving" => Self::Car,
            "transit" | "bus" | "ferry" | "shuttle" | "taxi" | "uber" => Self::Transit,
            "accommodation" | "hotel" | "airbnb" | "stay" | "lodging" | "apartment" => {
                Self::Accommodation
            }
            "dining" | "restaurant" | "meal" | "dinner" | "lunch" | "breakfast" => Self::Dining,
            "experience" | "tour" | "museum" | "concert" | "ticket" => Self::Experience,
            _ => Self::Activity,
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Flight => "Flight",
            Self::Train => "Train",
            Self::Car => "Car / Rental",
            Self::Transit => "Transit",
            Self::Accommodation => "Stay",
            Self::Dining => "Dining",
            Self::Experience => "Experience",
            Self::Activity => "Activity",
        }
    }

    #[must_use]
    pub fn badge_class(self) -> &'static str {
        match self {
            Self::Flight | Self::Train | Self::Car => "status-badge flight",
            Self::Accommodation => "status-badge accommodation",
            Self::Transit => "status-badge transit",
            Self::Dining | Self::Experience | Self::Activity => "status-badge activity",
        }
    }
}

impl std::fmt::Display for EventType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Flight => "flight",
            Self::Train => "train",
            Self::Car => "car",
            Self::Transit => "transit",
            Self::Accommodation => "accommodation",
            Self::Dining => "dining",
            Self::Experience => "experience",
            Self::Activity => "activity",
        };
        write!(f, "{s}")
    }
}

/// A single travel itinerary event carrying full Who / What / Where / When
/// details. Critical fields (`start_time`, `title`, location) may arrive
/// empty from incomplete emails; [`ItineraryEvent::missing_info`] flags them
/// prominently in the local Admin UI for manual fill-in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ItineraryEvent {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub start_time: Option<DateTime<Utc>>,
    #[serde(default)]
    pub end_time: Option<DateTime<Utc>>,
    /// Optional IANA timezone where the event starts / departs
    /// (e.g. `"America/New_York"` for a JFK departure).
    #[serde(default)]
    pub timezone: String,
    /// Optional IANA timezone where the event ends / arrives when different
    /// from `timezone` (e.g. `"Europe/Rome"` for an FCO arrival).
    #[serde(default)]
    pub end_timezone: String,
    #[serde(default)]
    pub location_name: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub city: String,
    /// Airline, hotel, Airbnb host, train/bus operator, or tour/venue provider.
    #[serde(default)]
    pub provider: String,
    /// People Zach is traveling with or meeting (companions). Blank when solo.
    #[serde(default)]
    pub who: String,
    /// Confirmation number, booking code, PNR, or reservation code.
    #[serde(default)]
    pub booking_ref: String,
    /// Flight number (`UA 104`), train number (`PKP EIP 1300`), or bus route
    /// (`FlixBus 042`, `Lux Express 314`) used for live tracking.
    #[serde(default)]
    pub tracking_number: String,
    /// Optional official carrier live-tracking URL (`https://...`), extracted
    /// from the confirmation email or known carrier tracker.
    #[serde(default)]
    pub tracking_url: String,
    /// Free-form notes: check-in rules, lockbox code, seat, gate, phone, etc.
    #[serde(default)]
    pub details: String,
    pub event_type: EventType,
    /// Origin of this entry (`"ai"`, `"manual"`, `"inbox"`, `"demo"`).
    #[serde(default = "default_source")]
    pub source: String,
}

fn default_source() -> String {
    "manual".to_owned()
}

/// Missing-field audit for a single event.
///
/// `critical` fields (missing start date/time, missing title, missing location)
/// are surfaced prominently in the Admin console so Zach can fill them in
/// manually; `optional` fields (missing address, end time, who) are gentle
/// hints that auto-clear when a later email fills in the blanks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingInfo {
    pub critical: Vec<String>,
    pub optional: Vec<String>,
}

impl MissingInfo {
    #[must_use]
    pub fn has_critical(&self) -> bool {
        !self.critical.is_empty()
    }

    #[must_use]
    pub fn summary(&self) -> String {
        if !self.critical.is_empty() {
            format!("Needs: {}", self.critical.join(", "))
        } else if !self.optional.is_empty() {
            format!("Optional: {}", self.optional.join(", "))
        } else {
            "Complete".to_owned()
        }
    }
}

impl ItineraryEvent {
    /// Inspect the event for missing critical and optional fields.
    #[must_use]
    pub fn missing_info(&self) -> MissingInfo {
        let mut critical = Vec::new();
        let mut optional = Vec::new();

        if self.title.trim().is_empty() {
            critical.push("title".to_owned());
        }
        if self.start_time.is_none() {
            critical.push("start date/time".to_owned());
        }
        if self.location_name.trim().is_empty() && self.city.trim().is_empty() {
            critical.push("location".to_owned());
        }

        if self.end_time.is_none() {
            optional.push("end time".to_owned());
        }
        if self.event_type != EventType::Flight && self.address.trim().is_empty() {
            optional.push("address".to_owned());
        }
        if self.provider.trim().is_empty() && self.who.trim().is_empty() {
            optional.push("provider/host".to_owned());
        }

        MissingInfo { critical, optional }
    }

    /// True when the event is currently active at `now`.
    /// Requires `start_time` (incomplete undated drafts are never shown as live).
    #[must_use]
    pub fn is_active_at(&self, now: DateTime<Utc>) -> bool {
        let Some(start) = self.start_time else {
            return false;
        };
        match self.end_time {
            Some(end) => start <= now && now <= end,
            None => start <= now && now <= start + chrono::Duration::hours(2),
        }
    }

    /// Build a clickable Google Maps search URL for this event's address/location.
    #[must_use]
    pub fn google_maps_url(&self) -> Option<String> {
        let query = if !self.address.trim().is_empty() {
            self.address.trim()
        } else if !self.location_name.trim().is_empty() {
            self.location_name.trim()
        } else {
            return None;
        };
        let encoded: String = query
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                b' ' => "+".to_owned(),
                other => format!("%{other:02X}"),
            })
            .collect();
        Some(format!(
            "https://www.google.com/maps/search/?api=1&query={encoded}"
        ))
    }

    /// Human-readable place summary (e.g. `"Grand Hotel (Riga, Latvia)"`).
    #[must_use]
    pub fn display_place(&self) -> String {
        let loc = self.location_name.trim();
        let city = self.city.trim();
        match (loc.is_empty(), city.is_empty()) {
            (false, false)
                if !loc
                    .to_ascii_lowercase()
                    .contains(&city.to_ascii_lowercase()) =>
            {
                format!("{loc} ({city})")
            }
            (false, _) => loc.to_owned(),
            (true, false) => city.to_owned(),
            (true, true) => "Location TBD".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhitelistEmail {
    pub email: String,
    pub role: String, // "admin" or "viewer"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserSession {
    pub email: String,
    pub role: String,
    pub exp: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub email: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyOtpRequest {
    pub email: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub message: String,
    #[serde(default)]
    pub history: Vec<ChatMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatResponse {
    pub reply: String,
    pub parsed_events: Option<Vec<ItineraryEvent>>,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub updated: usize,
    #[serde(default)]
    pub flagged_critical: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TripNotes {
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishResponse {
    pub output_path: String,
    pub event_count: usize,
    pub undated_skipped_count: usize,
    pub updated_at: String,
    pub backup_path: Option<String>,
    #[serde(default)]
    pub pushed: bool,
    #[serde(default)]
    pub push_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxScanResponse {
    pub files_processed: usize,
    pub added: usize,
    pub updated: usize,
    pub flagged_critical: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupFileDto {
    pub filename: String,
    pub size_bytes: u64,
    pub modified_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupStatusDto {
    pub backup_dir: String,
    pub interval_secs: u64,
    pub keep_count: usize,
    pub last_backup_at: Option<String>,
    pub last_filename: Option<String>,
    pub last_size_bytes: Option<u64>,
    pub last_outcome: String,
    pub last_error: Option<String>,
    pub recent_files: Vec<BackupFileDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManualBackupResultDto {
    pub filename: String,
    pub size_bytes: u64,
    pub created_at: String,
    pub pruned: usize,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use chrono::TimeZone;

    fn sample_event() -> ItineraryEvent {
        ItineraryEvent {
            id: "ev-1".to_owned(),
            title: "Train to Boston".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 9, 10, 14, 0, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 9, 10, 18, 0, 0).unwrap()),
            timezone: "America/New_York".to_owned(),
            end_timezone: String::new(),
            location_name: "Penn Station".to_owned(),
            address: "234 W 31st St, New York, NY".to_owned(),
            city: "New York, NY".to_owned(),
            provider: "Amtrak Acela".to_owned(),
            who: String::new(),
            booking_ref: "AMK992".to_owned(),
            tracking_number: "Acela 2154".to_owned(),
            tracking_url: String::new(),
            details: "Car 4 Seat 12A".to_owned(),
            event_type: EventType::Train,
            source: "ai".to_owned(),
        }
    }

    #[test]
    fn complete_event_reports_no_missing_fields() {
        let ev = sample_event();
        let info = ev.missing_info();
        assert!(!info.has_critical());
        assert!(info.optional.is_empty());
        assert_eq!(info.summary(), "Complete");
    }

    #[test]
    fn missing_start_date_is_flagged_critical_and_never_active() {
        let mut ev = sample_event();
        ev.start_time = None;
        ev.address.clear();

        let info = ev.missing_info();
        assert!(info.has_critical());
        assert!(info.critical.contains(&"start date/time".to_owned()));
        assert!(info.optional.contains(&"address".to_owned()));
        assert!(!ev.is_active_at(Utc.with_ymd_and_hms(2026, 9, 10, 15, 0, 0).unwrap()));

        // Flights do NOT need a street address and must not flag "Optional: address".
        ev.event_type = EventType::Flight;
        let flight_info = ev.missing_info();
        assert!(!flight_info.optional.contains(&"address".to_owned()));
    }

    #[test]
    fn maps_url_encodes_address_cleanly() {
        let ev = sample_event();
        let url = ev.google_maps_url().unwrap();
        assert!(url.starts_with("https://www.google.com/maps/search/?api=1&query="));
        assert!(url.contains("234+W+31st+St"));
    }
}
