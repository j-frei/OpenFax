#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    #[default]
    Auto,
    T38,
    T38Direct,
    Audio,
}

impl Route {
    pub const ALL: [Self; 4] = [Self::Auto, Self::T38, Self::Audio, Self::T38Direct];

    pub fn label(self, language: openfax::archive::Language) -> &'static str {
        match self {
            Self::Auto => language.text("Automatic (recommended)", "Automatisch (empfohlen)"),
            Self::T38 => language.text(
                "T.38 required after audio setup",
                "T.38 nach Audio-Verbindungsaufbau erforderlich",
            ),
            Self::T38Direct => {
                language.text("Direct T.38 (specialist)", "Direktes T.38 (Spezialmodus)")
            }
            Self::Audio => language.text("Audio only (G.711)", "Nur Audio (G.711)"),
        }
    }

    pub fn help(self, language: openfax::archive::Language) -> &'static str {
        match self {
            Self::Auto => language.text(
                "Starts with audio. Uses T.38 if the peer offers it before fax training. Otherwise the fax continues over audio on the same call.",
                "Beginnt mit Audio. Wechselt zu T.38, wenn die Gegenstelle es vor dem Faxtraining anbietet. Andernfalls läuft der Faxversand im selben Anruf über Audio weiter.",
            ),
            Self::Audio => language.text(
                "Sends the entire fax as audio and declines a T.38 switch.",
                "Überträgt das gesamte Fax als Audio und lehnt einen T.38-Wechsel ab.",
            ),
            Self::T38 => language.text(
                "Starts with audio and sends pages only after the peer switches to T.38.",
                "Beginnt mit Audio und sendet Seiten erst, nachdem die Gegenstelle zu T.38 gewechselt hat.",
            ),
            Self::T38Direct => language.text(
                "Offers T.38 in the first request. A SIP 488 means that offer was rejected.",
                "Bietet T.38 bereits in der ersten Anfrage an. SIP 488 bedeutet, dass das Angebot abgelehnt wurde.",
            ),
        }
    }

    pub fn sip_mode(self) -> openfax::media::Mode {
        use openfax::media::Mode;
        match self {
            Self::Auto => Mode::Auto,
            Self::T38 => Mode::T38Switch,
            Self::T38Direct => Mode::T38,
            Self::Audio => Mode::G711,
        }
    }
}
