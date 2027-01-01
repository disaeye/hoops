use hoops_core::{
    validate_id_string, CanonicalLeBytes, CanonicalReader, DecodeError, MatchInitSpecV2,
    DEBUG_FRAME_BYTES, PUBLIC_FRAME_BYTES,
};
use serde::{Deserialize, Serialize};

pub const HPS1_MAGIC: [u8; 4] = *b"HPS1";
pub const HPS1_VERSION_V1: u16 = 1;
pub const HPS1_VERSION: u16 = 2;

#[repr(u8)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum StreamVisibility {
    PublicOnly = 0,
    AuthoritativeFull = 1,
}

impl StreamVisibility {
    pub fn from_u8(v: u8) -> Result<Self, DecodeError> {
        match v {
            0 => Ok(Self::PublicOnly),
            1 => Ok(Self::AuthoritativeFull),
            _ => Err(DecodeError::InvalidEnumValue {
                field: "Hps1Header.stream_visibility",
                value: v as u32,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hps1RosterEntry {
    pub roster_idx: u8,
    pub jersey_number_code: u8,
    pub player_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hps1RosterPhysical {
    pub roster_idx: u8,
    pub height_cm: u16,
    pub weight_kg_x10: u16,
    pub torso_depth_mm: u16,
    pub shoulder_half_mm: u16,
    pub screen_half_mm: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hps1Header {
    pub format_version: u16,
    pub stream_visibility: StreamVisibility,
    pub roster_count: u8,
    pub frame_size_bytes: u16,
    pub debug_frame_size_bytes: u16,
    pub court_length_mm: u32,
    pub court_width_mm: u32,
    pub home_team_id: String,
    pub away_team_id: String,
    pub roster: Vec<Hps1RosterEntry>,
    pub play_dict: Vec<(u16, String)>,
    pub def_dict: Vec<(u16, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roster_physical: Vec<Hps1RosterPhysical>,
}

impl Hps1Header {
    pub fn from_init_spec(spec: &MatchInitSpecV2, visibility: StreamVisibility) -> Self {
        let mut roster = Vec::with_capacity(30);
        let mut roster_physical = Vec::with_capacity(30);
        let to_phys = |roster_idx: u8, phys: &hoops_core::PhysicalProfile| Hps1RosterPhysical {
            roster_idx,
            height_cm: phys.height_cm.round().clamp(140.0, 260.0) as u16,
            weight_kg_x10: (phys.weight_kg * 10.0).round().clamp(450.0, 2200.0) as u16,
            torso_depth_mm: (phys.torso_depth_half_m() * 1000.0)
                .round()
                .clamp(120.0, 450.0) as u16,
            shoulder_half_mm: (phys.shoulder_half_width_m() * 1000.0)
                .round()
                .clamp(200.0, 550.0) as u16,
            screen_half_mm: (phys.screen_half_width_m() * 1000.0)
                .round()
                .clamp(250.0, 650.0) as u16,
        };
        for (rank, p) in spec.home_team.players.iter().enumerate().take(15) {
            let r_idx = rank as u8;
            roster.push(Hps1RosterEntry {
                roster_idx: r_idx,
                jersey_number_code: p.jersey_number_code,
                player_id: p.player_id.clone(),
                display_name: p.display_name.clone(),
            });
            roster_physical.push(to_phys(r_idx, &p.physical));
        }
        for (rank, p) in spec.away_team.players.iter().enumerate().take(15) {
            let r_idx = (15 + rank) as u8;
            roster.push(Hps1RosterEntry {
                roster_idx: r_idx,
                jersey_number_code: p.jersey_number_code,
                player_id: p.player_id.clone(),
                display_name: p.display_name.clone(),
            });
            roster_physical.push(to_phys(r_idx, &p.physical));
        }

        let (play_dict, def_dict) = match visibility {
            StreamVisibility::PublicOnly => (Vec::new(), Vec::new()),
            StreamVisibility::AuthoritativeFull => (
                spec.tactical_catalog
                    .iter()
                    .flat_map(|catalog| &catalog.actions)
                    .map(|action| (action.action_id, action.name.as_str().to_owned()))
                    .collect(),
                spec.defenses
                    .iter()
                    .flat_map(|plan| &plan.pnr_rules)
                    .enumerate()
                    .map(|(i, rule)| (i as u16, rule.rule_id.as_str().to_owned()))
                    .collect(),
            ),
        };

        Self {
            format_version: HPS1_VERSION,
            stream_visibility: visibility,
            roster_count: 30,
            frame_size_bytes: PUBLIC_FRAME_BYTES as u16,
            debug_frame_size_bytes: if visibility == StreamVisibility::PublicOnly {
                0
            } else {
                DEBUG_FRAME_BYTES as u16
            },
            court_length_mm: (spec.ruleset.court.length_m * 1000.0).round() as u32,
            court_width_mm: (spec.ruleset.court.width_m * 1000.0).round() as u32,
            home_team_id: spec.home_team.team_id.clone(),
            away_team_id: spec.away_team.team_id.clone(),
            roster,
            play_dict,
            def_dict,
            roster_physical,
        }
    }

    pub fn lookup_player(&self, roster_idx: u8) -> Option<&Hps1RosterEntry> {
        self.roster.iter().find(|r| r.roster_idx == roster_idx)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(512);
        self.write_canonical_le(&mut out);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        Self::from_canonical_le_bytes(bytes)
    }
}

impl CanonicalLeBytes for Hps1Header {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&HPS1_MAGIC);
        self.format_version.write_canonical_le(out);
        out.push(self.stream_visibility as u8);
        out.push(self.roster_count);
        self.frame_size_bytes.write_canonical_le(out);
        self.debug_frame_size_bytes.write_canonical_le(out);
        out.extend_from_slice(&[0u8; 4]); // reserved == 0
        self.court_length_mm.write_canonical_le(out);
        self.court_width_mm.write_canonical_le(out);
        self.home_team_id.write_canonical_le(out);
        self.away_team_id.write_canonical_le(out);
        (self.roster.len() as u8).write_canonical_le(out);
        for r in &self.roster {
            r.roster_idx.write_canonical_le(out);
            r.jersey_number_code.write_canonical_le(out);
            r.player_id.write_canonical_le(out);
            r.display_name.write_canonical_le(out);
        }
        self.play_dict.write_canonical_le(out);
        self.def_dict.write_canonical_le(out);
        if self.format_version >= HPS1_VERSION {
            (self.roster_physical.len() as u8).write_canonical_le(out);
            for rp in &self.roster_physical {
                rp.roster_idx.write_canonical_le(out);
                rp.height_cm.write_canonical_le(out);
                rp.weight_kg_x10.write_canonical_le(out);
                rp.torso_depth_mm.write_canonical_le(out);
                rp.shoulder_half_mm.write_canonical_le(out);
                rp.screen_half_mm.write_canonical_le(out);
            }
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let magic = reader.read_bytes(4)?;
        if magic != HPS1_MAGIC {
            return Err(DecodeError::InvalidMagic);
        }
        let format_version = u16::read_canonical_le(reader)?;
        if format_version != HPS1_VERSION_V1 && format_version != HPS1_VERSION {
            return Err(DecodeError::UnsupportedVersion {
                version: format_version,
            });
        }
        let stream_visibility = StreamVisibility::from_u8(reader.read_u8()?)?;
        let roster_count = reader.read_u8()?;
        if roster_count > 30 {
            return Err(DecodeError::InvalidFieldValue {
                field: "Hps1Header.roster_count",
            });
        }
        let frame_size_bytes = u16::read_canonical_le(reader)?;
        if frame_size_bytes as usize != PUBLIC_FRAME_BYTES {
            return Err(DecodeError::InvalidFieldValue {
                field: "Hps1Header.frame_size_bytes",
            });
        }
        let debug_frame_size_bytes = u16::read_canonical_le(reader)?;
        reader.read_zero_pad(4)?;
        let court_length_mm = u32::read_canonical_le(reader)?;
        let court_width_mm = u32::read_canonical_le(reader)?;
        let home_team_id = String::read_canonical_le(reader)?;
        validate_id_string(&home_team_id)?;
        let away_team_id = String::read_canonical_le(reader)?;
        validate_id_string(&away_team_id)?;

        let r_len = reader.read_u8()? as usize;
        if r_len > 30 {
            return Err(DecodeError::InvalidFieldValue {
                field: "Hps1Header.roster_len",
            });
        }
        let mut roster = Vec::with_capacity(r_len);
        for _ in 0..r_len {
            let roster_idx = reader.read_u8()?;
            if roster_idx >= roster_count {
                return Err(DecodeError::InvalidRosterIndex {
                    idx: roster_idx,
                    roster_count,
                });
            }
            let jersey_number_code = reader.read_u8()?;
            if jersey_number_code > 100 {
                return Err(DecodeError::InvalidEnumValue {
                    field: "jersey_number_code",
                    value: jersey_number_code as u32,
                });
            }
            let player_id = String::read_canonical_le(reader)?;
            validate_id_string(&player_id)?;
            let display_name = String::read_canonical_le(reader)?;
            validate_id_string(&display_name)?;
            roster.push(Hps1RosterEntry {
                roster_idx,
                jersey_number_code,
                player_id,
                display_name,
            });
        }
        let play_dict = Vec::<(u16, String)>::read_canonical_le(reader)?;
        let def_dict = Vec::<(u16, String)>::read_canonical_le(reader)?;
        if stream_visibility == StreamVisibility::PublicOnly
            && (!play_dict.is_empty() || !def_dict.is_empty())
        {
            return Err(DecodeError::PrivateDictInPublicStream);
        }

        let mut roster_physical = Vec::new();
        if format_version >= HPS1_VERSION {
            let p_len = reader.read_u8()? as usize;
            if p_len > 30 {
                return Err(DecodeError::InvalidFieldValue {
                    field: "Hps1Header.roster_physical_len",
                });
            }
            roster_physical.reserve(p_len);
            let mut seen_phys = 0u32;
            for _ in 0..p_len {
                let roster_idx = reader.read_u8()?;
                if roster_idx >= roster_count
                    || (roster_idx < 32 && (seen_phys & (1u32 << roster_idx)) != 0)
                {
                    return Err(DecodeError::InvalidRosterIndex {
                        idx: roster_idx,
                        roster_count,
                    });
                }
                if roster_idx < 32 {
                    seen_phys |= 1u32 << roster_idx;
                }
                let height_cm = u16::read_canonical_le(reader)?;
                let weight_kg_x10 = u16::read_canonical_le(reader)?;
                let torso_depth_mm = u16::read_canonical_le(reader)?;
                let shoulder_half_mm = u16::read_canonical_le(reader)?;
                let screen_half_mm = u16::read_canonical_le(reader)?;
                roster_physical.push(Hps1RosterPhysical {
                    roster_idx,
                    height_cm,
                    weight_kg_x10,
                    torso_depth_mm,
                    shoulder_half_mm,
                    screen_half_mm,
                });
            }
        }

        Ok(Self {
            format_version,
            stream_visibility,
            roster_count,
            frame_size_bytes,
            debug_frame_size_bytes,
            court_length_mm,
            court_width_mm,
            home_team_id,
            away_team_id,
            roster,
            play_dict,
            def_dict,
            roster_physical,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hps1_v2_roundtrips_roster_physical_and_decodes_v1_backwards_compat() {
        let mut h = Hps1Header {
            format_version: HPS1_VERSION,
            stream_visibility: StreamVisibility::PublicOnly,
            roster_count: 30,
            frame_size_bytes: 124,
            debug_frame_size_bytes: 0,
            court_length_mm: 28651,
            court_width_mm: 15240,
            home_team_id: "home".to_string(),
            away_team_id: "away".to_string(),
            roster: vec![
                Hps1RosterEntry {
                    roster_idx: 0,
                    jersey_number_code: 4,
                    player_id: "p0".to_string(),
                    display_name: "Guard".to_string(),
                },
                Hps1RosterEntry {
                    roster_idx: 15,
                    jersey_number_code: 15,
                    player_id: "p15".to_string(),
                    display_name: "Center".to_string(),
                },
            ],
            play_dict: vec![],
            def_dict: vec![],
            roster_physical: vec![
                Hps1RosterPhysical {
                    roster_idx: 0,
                    height_cm: 188,
                    weight_kg_x10: 860,
                    torso_depth_mm: 248,
                    shoulder_half_mm: 295,
                    screen_half_mm: 375,
                },
                Hps1RosterPhysical {
                    roster_idx: 15,
                    height_cm: 213,
                    weight_kg_x10: 1250,
                    torso_depth_mm: 308,
                    shoulder_half_mm: 405,
                    screen_half_mm: 480,
                },
            ],
        };
        let encoded_v2 = h.to_bytes();
        let decoded_v2 = Hps1Header::from_bytes(&encoded_v2).unwrap();
        assert_eq!(decoded_v2, h);

        // Simulate a v1 header payload (no trailing roster_physical section)
        h.format_version = HPS1_VERSION_V1;
        h.roster_physical.clear();
        let encoded_v1 = h.to_bytes();
        let decoded_v1 = Hps1Header::from_bytes(&encoded_v1).unwrap();
        assert_eq!(decoded_v1.format_version, HPS1_VERSION_V1);
        assert!(decoded_v1.roster_physical.is_empty());
        assert_eq!(decoded_v1.roster.len(), 2);
    }
}
