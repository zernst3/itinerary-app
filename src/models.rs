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

/// Lifecycle status of an itinerary event (soft-cancel only — AI never hard-deletes).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EventStatus {
    #[default]
    Scheduled,
    Canceled,
}

/// Live traveler check-in status (updated via 1-tap check-in buttons on mobile).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CheckInStatus {
    #[default]
    Pending,
    /// Transport departure milestone: at airport/station or boarded.
    CheckedIn,
    Arrived,
    /// Lodging departure milestone: checked out of accommodation.
    CheckedOut,
    Delayed,
    Changed,
    Canceled,
}

/// Overarching trip container scoping AI context and dividing the family timeline.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Trip {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub start_date: String,
    #[serde(default)]
    pub end_date: String,
    #[serde(default)]
    pub notes: String,
    /// Private free-text planning context for the AI agent (e.g. "In Europe
    /// until March 1, bouncing between Italy and Poland"). Included in Gemini
    /// prompts to judge trip continuity and NEVER published to the family page.
    #[serde(default)]
    pub ai_context: String,
    /// Optional 256-bit hex capability token for sharing ONLY this trip via
    /// `/trip/{share_token}` without requiring the master family access key.
    /// Empty string means link sharing is disabled. NEVER published in snapshots.
    #[serde(default)]
    pub share_token: String,
    /// When `true`, `/api/shared/{token}` strips `booking_ref` and `details`
    /// (confirmation codes, lockbox PINs, host phone numbers) from shared events.
    #[serde(default = "default_true")]
    pub share_hide_private_notes: bool,
    /// Optional parent trip ID (e.g. a weekend side-trip inside a longer Europe
    /// trip). Sharing the parent trip automatically includes its sub-trips and
    /// routes sub-trip notifications to parent-trip subscribers too, while
    /// sharing a sub-trip stays strictly scoped to that sub-trip.
    #[serde(default)]
    pub parent_trip_id: String,
}

const fn default_true() -> bool {
    true
}

/// Whether two trips have overlapping date ranges (`YYYY-MM-DD`). If either
/// trip does not yet have a `start_date`, returns `true` so draft trips can be
/// linked before dates are finalized.
#[must_use]
pub fn trips_dates_overlap(a: &Trip, b: &Trip) -> bool {
    let a_start = a.start_date.trim();
    let b_start = b.start_date.trim();
    if a_start.is_empty() || b_start.is_empty() {
        return true;
    }
    let a_end = if a.end_date.trim().is_empty() {
        a_start
    } else {
        a.end_date.trim()
    };
    let b_end = if b.end_date.trim().is_empty() {
        b_start
    } else {
        b.end_date.trim()
    };
    a_start <= b_end && b_start <= a_end
}

/// Returns `root_trip_id` plus every descendant trip linked via
/// `parent_trip_id` (cycle-safe BFS).
#[must_use]
pub fn scoped_trip_ids(root_trip_id: &str, trips: &[Trip]) -> std::collections::HashSet<String> {
    let mut visited = std::collections::HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    if !root_trip_id.trim().is_empty() {
        visited.insert(root_trip_id.to_owned());
        queue.push_back(root_trip_id.to_owned());
    }
    while let Some(cur) = queue.pop_front() {
        for t in trips {
            if t.parent_trip_id == cur && visited.insert(t.id.clone()) {
                queue.push_back(t.id.clone());
            }
        }
    }
    visited
}

/// Whether `candidate_parent` is a valid parent trip for `child`:
/// - cannot be the same trip (no self-parenting),
/// - cannot create a cycle (`candidate_parent` must not already be a descendant of `child`),
/// - must overlap `child`'s dates (when both trips have dates).
#[must_use]
pub fn can_be_parent_trip(candidate_parent: &Trip, child: &Trip, all_trips: &[Trip]) -> bool {
    if candidate_parent.id.trim().is_empty() || candidate_parent.id == child.id {
        return false;
    }
    if !child.id.trim().is_empty()
        && scoped_trip_ids(&child.id, all_trips).contains(&candidate_parent.id)
    {
        return false;
    }
    trips_dates_overlap(candidate_parent, child)
}

/// Request body for `POST /api/admin/trips/{id}/share`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShareTripRequest {
    /// `"enable"` | `"regenerate"` | `"revoke"`
    pub action: String,
    /// Optional override for whether booking refs & private notes are hidden.
    #[serde(default)]
    pub hide_private_notes: Option<bool>,
}

/// Response body for `POST /api/admin/trips/{id}/share`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShareTripResponse {
    pub trip_id: String,
    pub share_token: String,
    pub share_path: String,
    pub hide_private_notes: bool,
}

/// A single travel itinerary event carrying full Who / What / Where / When
/// details. Critical fields (`start_time`, `title`, location) may arrive
/// empty from incomplete emails; [`ItineraryEvent::missing_info`] flags them
/// prominently in the local Admin UI for manual fill-in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ItineraryEvent {
    pub id: String,
    /// Owning trip id (defaults to `"default-trip"` for pre-multi-trip data).
    #[serde(default)]
    pub trip_id: String,
    pub title: String,
    #[serde(default)]
    pub start_time: Option<DateTime<Utc>>,
    #[serde(default)]
    pub end_time: Option<DateTime<Utc>>,
    /// Original scheduled start time preserved ONLY when an event is delayed/rescheduled
    /// (cleared on silent user corrections so family sees strikethrough only for true delays).
    #[serde(default)]
    pub original_start_time: Option<DateTime<Utc>>,
    /// Original scheduled end/arrival time preserved ONLY when delayed/rescheduled.
    #[serde(default)]
    pub original_end_time: Option<DateTime<Utc>>,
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
    /// Soft-cancel status (`scheduled` | `canceled`). AI never hard-deletes events.
    #[serde(default)]
    pub status: EventStatus,
    /// Optional live status note shown prominently to family (e.g. "Bus delayed — no ETA yet").
    #[serde(default)]
    pub status_note: String,
    /// Traveler check-in state for arrival/delay notifications.
    #[serde(default)]
    pub check_in_status: CheckInStatus,
    /// Optional revised ETA when delayed.
    #[serde(default)]
    pub check_in_eta: Option<DateTime<Utc>>,
    /// Timestamp of the last admin check-in reminder sent for this event.
    #[serde(default)]
    pub last_reminded_at: Option<DateTime<Utc>>,
    /// Number of admin check-in reminders sent for the current phase.
    #[serde(default)]
    pub reminder_count: u32,
    /// Optional unguessable 256-bit hex token for the 4K Live Postcard JPEG stored on
    /// `/data/postcards/{token}.jpg` and served at `/api/postcard/{token}.jpg`.
    #[serde(default)]
    pub postcard_token: String,
    /// Legacy inline JPEG data URL (kept for backwards compatibility; new 4K uploads use `postcard_token`).
    #[serde(default)]
    pub postcard_image: String,
    /// Optional short caption displayed alongside the Live Postcard.
    #[serde(default)]
    pub postcard_caption: String,
    /// Timestamp when the Live Postcard was attached.
    #[serde(default)]
    pub postcard_taken_at: Option<DateTime<Utc>>,
    /// Private, admin-only boarding passes / train / bus / museum tickets
    /// attached to this event. STRIPPED from `itinerary.enc.json` and
    /// `/api/shared/{token}` so barcodes/PNRs are NEVER exposed to family or guests.
    #[serde(default)]
    pub passes: Vec<TicketPass>,
}

/// A private, admin-only boarding pass or ticket attached to an itinerary event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TicketPass {
    pub id: String,
    #[serde(default)]
    pub label: String,
    /// `"aztec" | "qr" | "pdf417" | "code128" | "image" | "pdf"`
    #[serde(default)]
    pub barcode_format: String,
    /// Raw decoded barcode string (e.g., IATA BCBP string or QR ticket payload).
    #[serde(default)]
    pub barcode_data: String,
    /// Optional 48-hex-char file token for the original uploaded image or PDF
    /// stored under `/data/passes/{image_token}.{image_ext}` and served ONLY
    /// through admin-authenticated `GET /api/admin/passes/{image_token}`.
    #[serde(default)]
    pub image_token: String,
    /// `"png" | "jpg" | "pdf"` (empty when no file backup is stored).
    #[serde(default)]
    pub image_ext: String,
    #[serde(default)]
    pub carrier: String,
    #[serde(default)]
    pub flight_or_route: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub destination: String,
    #[serde(default)]
    pub seat: String,
    #[serde(default)]
    pub gate: String,
    #[serde(default)]
    pub boarding_group: String,
    #[serde(default)]
    pub pnr: String,
    pub added_at: DateTime<Utc>,
}

/// Request body for `POST /api/admin/events/{id}/pass` and `POST /api/admin/passes/auto-attach`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AttachPassRequest {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub barcode_format: String,
    #[serde(default)]
    pub barcode_data: String,
    /// Base64-encoded PNG/JPEG/PDF/`.pkpass` file (with or without `data:...;base64,` prefix).
    #[serde(default)]
    pub file_base64: String,
    /// Original filename (used to detect `.pkpass`, `.pdf`, `.png`, `.jpg`).
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub seat: String,
    #[serde(default)]
    pub gate: String,
    #[serde(default)]
    pub boarding_group: String,
    #[serde(default)]
    pub pnr: String,
}

/// Response body for `POST /api/admin/passes/auto-attach`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoAttachPassResponse {
    pub attached: bool,
    pub ambiguous: bool,
    pub matched_event_id: Option<String>,
    pub matched_event_title: Option<String>,
    pub pass: TicketPass,
    pub message: String,
}

/// Request payload for `POST /api/events/{id}/postcard`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostcardUpdateRequest {
    /// Compressed JPEG/WebP data URL (`data:image/jpeg;base64,...`), or empty string to remove.
    #[serde(default)]
    pub image_data_url: String,
    #[serde(default)]
    pub caption: String,
    /// When true, sends a rich family push notification carrying the postcard image banner.
    #[serde(default)]
    pub notify_family: bool,
}

/// Response payload for `POST /api/events/{id}/postcard`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostcardUpdateResponse {
    pub ok: bool,
    pub removed: bool,
    #[serde(default)]
    pub postcard_token: String,
    #[serde(default)]
    pub family_notified: usize,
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
    /// Requires `start_time` and `EventStatus::Scheduled` (undated drafts and
    /// canceled events are never shown as live).
    #[must_use]
    pub fn is_active_at(&self, now: DateTime<Utc>) -> bool {
        if self.status == EventStatus::Canceled {
            return false;
        }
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

/// One AI-proposed event action held in a pending review draft when Gemini has
/// low/medium confidence, clarifying questions, or proposes an edit/cancel while
/// `allow_edit_cancel` is unchecked.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingDraftItem {
    /// `"add"`, `"update"`, or `"cancel"`.
    #[serde(default = "default_draft_action")]
    pub action: String,
    #[serde(default)]
    pub updates_event_id: Option<String>,
    #[serde(default)]
    pub cancel_reason: String,
    /// When `true` on an `"update"`, resets `check_in_status` to `Pending` and
    /// clears `status_note` / `check_in_eta` (e.g. "Remove boarded/arrived flags").
    #[serde(default)]
    pub reset_check_in: bool,
    /// When `true` on an `"update"`, indicates a real carrier/event delay or reschedule
    /// (preserves original times for strikethrough and triggers delay push notifications),
    /// vs. `false` for a silent user correction/typo fix.
    #[serde(default)]
    pub is_delay_or_reschedule: bool,
    pub event: ItineraryEvent,
}

fn default_draft_action() -> String {
    "add".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub message: String,
    #[serde(default)]
    pub history: Vec<ChatMessage>,
    /// Selected trip id scoping AI context strictly to one trip.
    #[serde(default)]
    pub trip_id: String,
    /// Explicit permission checkbox: allow AI to overwrite existing fields or
    /// soft-cancel events (never hard-delete).
    #[serde(default)]
    pub allow_edit_cancel: bool,
    /// Override button: commit `pending_drafts` immediately even if AI was unsure.
    #[serde(default)]
    pub force_save: bool,
    /// Drafts held from the prior turn during clarification or Override.
    #[serde(default)]
    pub pending_drafts: Vec<PendingDraftItem>,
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
    pub canceled: usize,
    #[serde(default)]
    pub flagged_critical: Vec<String>,
    /// `"high"`, `"medium"`, or `"low"`.
    #[serde(default = "default_confidence")]
    pub confidence: String,
    #[serde(default)]
    pub questions: Vec<String>,
    #[serde(default)]
    pub needs_clarification: bool,
    #[serde(default)]
    pub pending_drafts: Vec<PendingDraftItem>,
}

fn default_confidence() -> String {
    "high".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventStatusUpdateRequest {
    pub status: EventStatus,
    #[serde(default)]
    pub status_note: Option<String>,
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

/// Role for a Web Push subscription (`admin` receives check-in reminder pings;
/// `family` receives live arrival/delay/change notifications).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PushSubscriptionRole {
    #[default]
    Family,
    Admin,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PushSubscriptionRecord {
    pub id: String,
    pub role: PushSubscriptionRole,
    pub endpoint: String,
    #[serde(default)]
    pub p256dh: String,
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub label: String,
    pub created_at: String,
    /// `None` for full-itinerary family/admin subscribers; `Some(trip_id)` for
    /// guests who subscribed from a single-trip `/trip/{token}` share link.
    #[serde(default)]
    pub trip_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushSubscribeRequest {
    #[serde(default)]
    pub role: PushSubscriptionRole,
    pub endpoint: String,
    #[serde(default)]
    pub p256dh: String,
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub label: String,
    /// Optional 64-hex-char trip share token when subscribing from `/trip/{token}`.
    #[serde(default)]
    pub share_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VapidKeyResponse {
    pub configured: bool,
    pub public_key: String,
}

/// 1-tap traveler check-in action from mobile `/admin`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CheckInAction {
    CheckedIn,
    Arrived,
    CheckedOut,
    Delayed,
    Changed,
    Canceled,
    Undo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckInRequest {
    pub action: CheckInAction,
    #[serde(default)]
    pub new_eta: Option<DateTime<Utc>>,
    #[serde(default)]
    pub note: String,
    /// Only used when `action == Changed`: if true, sends `note` to Gemini
    /// with edit/cancel enabled to adjust the itinerary; otherwise attaches
    /// a plain status note visible to family.
    #[serde(default)]
    pub send_to_ai: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckInResponse {
    pub event: ItineraryEvent,
    pub family_notified: usize,
    pub ai_reply: Option<String>,
    pub published: bool,
    pub push_message: Option<String>,
}

/// Latest non-sensitive push notification notice fetched by `sw.js` upon
/// receiving a payloadless VAPID wake push.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PushNotice {
    #[serde(default)]
    pub id: String,
    pub title: String,
    pub body: String,
    #[serde(default = "default_push_url")]
    pub url: String,
    #[serde(default = "default_push_tag")]
    pub tag: String,
    /// Optional rich banner image URL (e.g. `/api/postcard/<token>.jpg`) shown inside Android notifications.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub created_at: DateTime<Utc>,
}

fn default_push_url() -> String {
    "/".to_owned()
}

fn default_push_tag() -> String {
    "itinerary-family-update".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminBroadcastRequest {
    #[serde(default)]
    pub title: String,
    pub message: String,
}

/// Family reaction / optional short reply to a traveler check-in update.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckInReplyRecord {
    pub id: String,
    pub event_id: String,
    #[serde(default)]
    pub event_title: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub reaction: String,
    #[serde(default)]
    pub message: String,
    pub created_at: DateTime<Utc>,
}

/// Request payload for `POST /api/checkin/{id}/reply`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckInReplyRequest {
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub reaction: String,
    #[serde(default)]
    pub message: String,
}

/// Response payload for `POST /api/checkin/{id}/reply`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckInReplyResponse {
    pub ok: bool,
    pub reply: CheckInReplyRecord,
    pub admin_notified: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdminBroadcastResponse {
    pub notified: usize,
    pub pruned: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CronCheckInSummary {
    pub checked_events: usize,
    pub due_reminders: usize,
    pub admin_pings_sent: usize,
    pub snoozed_max_reached: usize,
}

fn default_trip_decision_action() -> String {
    "existing".to_owned()
}

/// Structured trip-assignment recommendation produced by Gemini.
///
/// - `"existing"`: attach events to an existing trip (`trip_id` / `trip_name`).
/// - `"create_new"`: create a new `Trip` (`trip_name`, optional `start_date`/`end_date`)
///   and file the events under it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TripDecision {
    #[serde(default = "default_trip_decision_action")]
    pub action: String,
    #[serde(default)]
    pub trip_id: Option<String>,
    #[serde(default)]
    pub trip_name: String,
    #[serde(default)]
    pub start_date: String,
    #[serde(default)]
    pub end_date: String,
    /// Optional new title when the traveler asks to rename an existing trip.
    #[serde(default)]
    pub rename_to: String,
    /// Optional amalgamated private trip planning context to save on the trip
    /// for future AI calls (never published to family).
    #[serde(default)]
    pub ai_context_update: String,
    /// Optional parent trip name or ID when the traveler states this trip is a
    /// sub-trip of another overlapping trip (e.g. "Europe Winter 2026 is the
    /// parent trip for this trip"). Empty string otherwise.
    #[serde(default)]
    pub parent_trip_name: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub alternatives: Vec<String>,
}

/// Active multi-turn inbound email clarification thread (`"Needs Review"`).
///
/// Keyed by a short 8-char `id` embedded in the subject (`[ref:<id>]`) and by
/// RFC 5322 `Message-Id`s so replying in the same Gmail/Outlook thread resumes
/// the conversation seamlessly while isolating strictly per verified sender.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailDraftThread {
    pub id: String,
    pub sender_email: String,
    pub subject: String,
    pub trip_id: String,
    #[serde(default)]
    pub suggested_trip: Option<TripDecision>,
    #[serde(default)]
    pub history: Vec<ChatMessage>,
    #[serde(default)]
    pub pending_drafts: Vec<PendingDraftItem>,
    #[serde(default)]
    pub message_ids: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use chrono::TimeZone;

    fn sample_event() -> ItineraryEvent {
        ItineraryEvent {
            id: "ev-1".to_owned(),
            trip_id: "default-trip".to_owned(),
            title: "Train to Boston".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 9, 10, 14, 0, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 9, 10, 18, 0, 0).unwrap()),
            original_start_time: None,
            original_end_time: None,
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
            passes: Vec::new(),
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
