use adsb::*;
use std::collections::HashMap;
use std::time::{Duration, SystemTime};
use MessageKind::*;

/// A tracked aircraft
#[derive(Debug, Clone)]
pub struct Aircraft {
    /// Unique 24-bit ICAO address assigned to an aircraft upon national registration
    pub icao_address: ICAOAddress,
    /// Current aircraft callsign
    pub callsign: Option<String>,
    /// Current altitude (feet)
    pub altitude: Option<u16>,
    /// Current heading (degrees)
    pub heading: Option<f64>,
    /// Current ground speed (knots)
    pub ground_speed: Option<f64>,
    /// Current vertical rate (feet per minute)
    pub vertical_rate: Option<i16>,
    /// Current latitude (degrees)
    pub latitude: Option<f64>,
    /// Current longitude (degrees)
    pub longitude: Option<f64>,
    /// Source for vertical rate information
    pub vertical_rate_source: Option<VerticalRateSource>,
    /// Timestamp for last received message
    pub last_seen: SystemTime,
    /// Last squawk code
    pub last_squawk: Option<Squawk>,
    /// Timestamp for the last time `latitude` and `longitude` were updated
    pub position_updated: Option<SystemTime>,
    last_cpr_even: Option<(CPRFrame, SystemTime)>,
    last_cpr_odd: Option<(CPRFrame, SystemTime)>,
}

/// Maximum time between an even and an odd CPR frame for them to be decoded together
const MAX_CPR_PAIR_AGE: Duration = Duration::from_secs(10);

impl Aircraft {
    fn new(icao_address: ICAOAddress, now: SystemTime) -> Self {
        Aircraft {
            icao_address,
            callsign: None,
            altitude: None,
            heading: None,
            ground_speed: None,
            vertical_rate: None,
            latitude: None,
            longitude: None,
            vertical_rate_source: None,
            last_seen: now,
            position_updated: None,
            last_cpr_even: None,
            last_cpr_odd: None,
            last_squawk: None,
        }
    }

    fn update_position(&mut self, cpr_frame: CPRFrame, now: SystemTime) {
        let last_parity = cpr_frame.parity.clone();
        match last_parity {
            Parity::Even => {
                self.last_cpr_even = Some((cpr_frame, now));
            }
            Parity::Odd => {
                self.last_cpr_odd = Some((cpr_frame, now));
            }
        }
        if let (Some((even, t_even)), Some((odd, t_odd))) =
            (&self.last_cpr_even, &self.last_cpr_odd)
        {
            let apart = t_even
                .duration_since(*t_odd)
                .or_else(|_| t_odd.duration_since(*t_even))
                .unwrap_or_default();
            if apart > MAX_CPR_PAIR_AGE {
                return;
            }
            let position = match last_parity {
                Parity::Even => cpr::get_position((odd, even)),
                Parity::Odd => cpr::get_position((even, odd)),
            };
            if let Some(Position {
                latitude,
                longitude,
            }) = position
            {
                self.latitude = Some(latitude);
                self.longitude = Some(longitude);
                self.position_updated = Some(now);
            }
        }
    }
}

/// Stores the set of currently tracked aircraft
#[derive(Default)]
pub struct Tracker {
    map: HashMap<ICAOAddress, Aircraft>,
}

impl Tracker {
    /// Create a new tracker
    pub fn new() -> Self {
        Tracker::default()
    }

    /// Update the tracker with a received ADSB message in AVR format
    pub fn update_with_avr(&mut self, frame: &str) -> Result<(), adsb::ParserError> {
        self.update_with_avr_at(frame, SystemTime::now())
    }

    /// Update the tracker with an ADSB message in AVR format received at `now`
    pub fn update_with_avr_at(
        &mut self,
        frame: &str,
        now: SystemTime,
    ) -> Result<(), adsb::ParserError> {
        let (message, _) = adsb::parse_avr(frame)?;
        self.update_with_message(message, now);
        Ok(())
    }

    /// Update the tracker with a received ADSB message in binary format
    pub fn update_with_binary(&mut self, frame: &[u8]) -> Result<(), adsb::ParserError> {
        self.update_with_binary_at(frame, SystemTime::now())
    }

    /// Update the tracker with an ADSB message in binary format received at `now`
    pub fn update_with_binary_at(
        &mut self,
        frame: &[u8],
        now: SystemTime,
    ) -> Result<(), adsb::ParserError> {
        let (message, _) = adsb::parse_binary(frame)?;
        self.update_with_message(message, now);
        Ok(())
    }

    /// Forget aircraft not heard for at least `max_age`
    pub fn expire(&mut self, max_age: Duration) {
        self.expire_at(max_age, SystemTime::now())
    }

    /// Forget aircraft not heard for at least `max_age` as of `now`
    pub fn expire_at(&mut self, max_age: Duration, now: SystemTime) {
        self.map
            .retain(|_, a| match now.duration_since(a.last_seen) {
                Ok(age) => age < max_age,
                Err(_) => true, // last_seen in the future: keep
            });
    }

    fn update_with_message(&mut self, message: Message, now: SystemTime) {
        match message {
            // Ignore ADS-B messages that fail their CRC: the payload or the address is corrupt
            Message {
                kind:
                    ADSBMessage {
                        icao_address,
                        kind,
                        crc: true,
                        ..
                    },
                ..
            } => self.update_with_adsb_message(icao_address, kind, now),
            Message {
                kind: ModeSMessage { icao_address, kind },
                ..
            } => self.update_with_mode_s_message(icao_address, kind, now),
            _ => (),
        };
    }

    fn update_with_adsb_message(
        &mut self,
        icao_address: ICAOAddress,
        kind: ADSBMessageKind,
        now: SystemTime,
    ) {
        use ADSBMessageKind::*;

        let aircraft = self.get_or_create_aircraft(icao_address, now);

        match kind {
            AircraftIdentification { callsign, .. } => {
                aircraft.callsign = Some(callsign.trim().to_string());
            }
            AirbornePosition {
                altitude,
                cpr_frame,
            } => {
                aircraft.altitude = Some(altitude);
                aircraft.update_position(cpr_frame, now);
            }
            AirborneVelocity {
                heading,
                ground_speed,
                vertical_rate,
                vertical_rate_source,
            } => {
                aircraft.heading = Some(heading);
                aircraft.ground_speed = Some(ground_speed);
                aircraft.vertical_rate = Some(vertical_rate);
                aircraft.vertical_rate_source = Some(vertical_rate_source);
            }
        }

        aircraft.last_seen = now;
    }

    fn update_with_mode_s_message(
        &mut self,
        icao_address: ICAOAddress,
        kind: ModeSMessageKind,
        now: SystemTime,
    ) {
        use ModeSMessageKind::*;

        // A Mode S reply has no address field: the transponder combines its address with the
        // checksum, and the address is what is left after checking it. A corrupted reply can't
        // be detected; it just gives a different address. So only accept replies from aircraft
        // already tracked through ADS-B, whose checksum is verified.
        let Some(aircraft) = self.map.get_mut(&icao_address) else {
            return;
        };

        match kind {
            SurveillanceIdentity { squawk } => {
                aircraft.last_squawk = Some(squawk);
            }
        }

        aircraft.last_seen = now;
    }

    fn get_or_create_aircraft(
        &mut self,
        icao_address: ICAOAddress,
        now: SystemTime,
    ) -> &mut Aircraft {
        self.map
            .entry(icao_address)
            .or_insert_with(|| Aircraft::new(icao_address, now))
    }

    /// Get a list of aircraft last seen in the given interval
    pub fn get_current_aircraft(&self, interval: &Duration) -> Vec<&Aircraft> {
        self.map
            .values()
            .filter(|a| match a.last_seen.elapsed() {
                Ok(elapsed) => elapsed < *interval,
                Err(_) => false,
            })
            .collect()
    }

    // Get a list of all tracked aircraft
    pub fn get_all_aircraft(&self) -> Vec<&Aircraft> {
        self.map.values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Airborne position, even and odd frames, ICAO 40621D (The 1090 Megahertz Riddle, ch. 5)
    const EVEN: &str = "*8D40621D58C382D690C8AC2863A7;";
    const ODD: &str = "*8D40621D58C386435CC412692AD6;";
    // Aircraft identification, callsign TEST1234, ICAO 40621D
    const IDENT: &str = "*8D40621D205054D4C72CF49C51F6;";
    // IDENT with one bit flipped in the callsign, so the CRC fails
    const IDENT_BAD_CRC: &str = "*8D40621D205054D4C72DF49C51F6;";
    // Mode S surveillance identity reply, squawk 1200, ICAO 40621D
    const SQUAWK_AVR: &str = "*280008081006BF;";
    // Aircraft identification, callsign KLM1023, ICAO 4840D6 (The 1090 Megahertz Riddle, ch. 3)
    const IDENT_KLM: &str = "*8D4840D6202CC371C32CE0576098;";
    // Mode S surveillance identity reply, squawk 1200, ICAO A40442 (adsb's tests)
    const SQUAWK_A40442: &str = "*28000808F460E0;";

    fn t(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    // The binary form of an AVR frame
    fn binary(avr: &str) -> Vec<u8> {
        let hex = avr.trim_start_matches('*').trim_end_matches(';');
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn last_seen_uses_given_time() {
        let mut tracker = Tracker::new();
        tracker.update_with_avr_at(EVEN, t(100)).unwrap();
        assert_eq!(tracker.get_all_aircraft()[0].last_seen, t(100));
        tracker.update_with_avr_at(EVEN, t(105)).unwrap();
        assert_eq!(tracker.get_all_aircraft()[0].last_seen, t(105));
    }

    #[test]
    fn last_seen_uses_given_time_binary() {
        let mut tracker = Tracker::new();
        tracker
            .update_with_binary_at(&binary(IDENT), t(200))
            .unwrap();
        assert_eq!(tracker.get_all_aircraft()[0].last_seen, t(200));
        tracker
            .update_with_binary_at(&binary(SQUAWK_AVR), t(201))
            .unwrap();
        let aircraft = tracker.get_all_aircraft();
        assert_eq!(aircraft.len(), 1);
        assert_eq!(aircraft[0].last_seen, t(201));
        assert!(aircraft[0].last_squawk.is_some());
    }

    #[test]
    fn expire_removes_only_silent_aircraft() {
        let mut tracker = Tracker::new();
        tracker.update_with_avr_at(EVEN, t(100)).unwrap(); // 40621D
        tracker.update_with_avr_at(IDENT_KLM, t(150)).unwrap(); // 4840D6
        tracker.expire_at(Duration::from_secs(60), t(170));
        let aircraft = tracker.get_all_aircraft();
        assert_eq!(aircraft.len(), 1);
        assert_eq!(aircraft[0].last_seen, t(150));
    }

    #[test]
    fn aircraft_starts_empty_after_expiry() {
        let mut tracker = Tracker::new();
        tracker.update_with_avr_at(IDENT, t(100)).unwrap();
        tracker.update_with_avr_at(SQUAWK_AVR, t(101)).unwrap();
        tracker.update_with_avr_at(EVEN, t(102)).unwrap();
        tracker.update_with_avr_at(ODD, t(103)).unwrap();
        let aircraft = tracker.get_all_aircraft();
        assert_eq!(aircraft.len(), 1);
        assert_eq!(aircraft[0].callsign.as_deref(), Some("TEST1234"));
        assert!(aircraft[0].last_squawk.is_some());
        assert!(aircraft[0].latitude.is_some());

        tracker.expire_at(Duration::from_secs(60), t(200));
        assert!(tracker.get_all_aircraft().is_empty());

        tracker.update_with_avr_at(EVEN, t(201)).unwrap();
        let aircraft = tracker.get_all_aircraft();
        assert_eq!(aircraft.len(), 1);
        assert_eq!(aircraft[0].callsign, None);
        assert_eq!(aircraft[0].last_squawk, None);
        assert_eq!(aircraft[0].latitude, None);
        assert_eq!(aircraft[0].longitude, None);
    }

    #[test]
    fn frames_11s_apart_give_no_position() {
        let mut tracker = Tracker::new();
        tracker.update_with_avr_at(EVEN, t(100)).unwrap();
        tracker.update_with_avr_at(ODD, t(111)).unwrap();
        assert_eq!(tracker.get_all_aircraft()[0].latitude, None);
        assert_eq!(tracker.get_all_aircraft()[0].longitude, None);

        // A new even frame pairs with the odd frame, which is now recent
        tracker.update_with_avr_at(EVEN, t(115)).unwrap();
        assert!(tracker.get_all_aircraft()[0].latitude.is_some());
    }

    #[test]
    fn frames_9s_apart_give_position() {
        let mut tracker = Tracker::new();
        tracker.update_with_avr_at(EVEN, t(100)).unwrap();
        tracker.update_with_avr_at(ODD, t(109)).unwrap();
        let aircraft = tracker.get_all_aircraft();
        let latitude = aircraft[0].latitude.unwrap();
        let longitude = aircraft[0].longitude.unwrap();
        assert!((latitude - 52.2658).abs() < 1e-3, "latitude {latitude}");
        assert!((longitude - 3.9389).abs() < 1e-3, "longitude {longitude}");
    }

    #[test]
    fn position_updated_unchanged_when_decode_fails() {
        let mut tracker = Tracker::new();
        tracker.update_with_avr_at(EVEN, t(100)).unwrap();
        assert_eq!(tracker.get_all_aircraft()[0].position_updated, None);
        tracker.update_with_avr_at(ODD, t(102)).unwrap();
        let aircraft = tracker.get_all_aircraft()[0].clone();
        assert_eq!(aircraft.position_updated, Some(t(102)));
        let position = (aircraft.latitude, aircraft.longitude);

        // The other frame is too old to pair with
        tracker.update_with_avr_at(ODD, t(200)).unwrap();
        let aircraft = tracker.get_all_aircraft()[0].clone();
        assert_eq!(aircraft.last_seen, t(200));
        assert_eq!(aircraft.position_updated, Some(t(102)));
        assert_eq!((aircraft.latitude, aircraft.longitude), position);

        // A recent pair that cannot be decoded together (latitude out of range)
        let aircraft = tracker.map.values_mut().next().unwrap();
        let frame = |latitude, parity| CPRFrame {
            position: Position {
                latitude,
                longitude: 0.0,
            },
            parity,
        };
        aircraft.update_position(frame(65536.0, Parity::Even), t(300));
        aircraft.update_position(frame(0.0, Parity::Odd), t(301));
        assert_eq!(aircraft.position_updated, Some(t(102)));
        assert_eq!((aircraft.latitude, aircraft.longitude), position);
    }

    #[test]
    fn adsb_message_with_bad_crc_is_ignored() {
        let mut tracker = Tracker::new();
        tracker.update_with_avr_at(IDENT_BAD_CRC, t(100)).unwrap();
        assert!(tracker.get_all_aircraft().is_empty());

        tracker.update_with_avr_at(IDENT, t(101)).unwrap();
        tracker.update_with_avr_at(IDENT_BAD_CRC, t(102)).unwrap();
        let aircraft = tracker.get_all_aircraft();
        assert_eq!(aircraft.len(), 1);
        assert_eq!(aircraft[0].callsign.as_deref(), Some("TEST1234"));
        assert_eq!(aircraft[0].last_seen, t(101));
    }

    #[test]
    fn squawk_from_untracked_aircraft_is_ignored() {
        let mut tracker = Tracker::new();
        tracker.update_with_avr_at(SQUAWK_A40442, t(100)).unwrap();
        tracker.update_with_avr_at(SQUAWK_AVR, t(101)).unwrap(); // 40621D, not yet tracked
        assert!(tracker.get_all_aircraft().is_empty());

        tracker.update_with_avr_at(IDENT, t(102)).unwrap(); // 40621D is now tracked
        tracker.update_with_avr_at(SQUAWK_A40442, t(103)).unwrap();
        tracker.update_with_avr_at(SQUAWK_AVR, t(104)).unwrap();
        let aircraft = tracker.get_all_aircraft();
        assert_eq!(aircraft.len(), 1);
        assert!(aircraft[0].last_squawk.is_some());
        assert_eq!(aircraft[0].last_seen, t(104));
    }
}
