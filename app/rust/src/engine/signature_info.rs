//! Signatures, between the app's form and the engine's.

use piuma_core::signature::{Accent, Signature, Template};
use piuma_core::{signature, AccountId};

use crate::api::engine::{
    EngineError, ErrorKind, SignatureAccent, SignatureInfo, SignatureTemplate,
};

impl From<Signature> for SignatureInfo {
    fn from(s: Signature) -> Self {
        SignatureInfo {
            id: s.id,
            account_id: s.account.0,
            label: s.label,
            template: match s.template {
                Template::Minimal => SignatureTemplate::Minimal,
                Template::Classic => SignatureTemplate::Classic,
                Template::Monogram => SignatureTemplate::Monogram,
                Template::Logo => SignatureTemplate::Logo,
            },
            name: s.name,
            role: s.role,
            company: s.company,
            phone: s.phone,
            website: s.website,
            accent: match s.accent {
                Accent::Blue => SignatureAccent::Blue,
                Accent::Black => SignatureAccent::Black,
                Accent::Terracotta => SignatureAccent::Terracotta,
            },
            logo: s.logo.map(|l| l.data),
            for_new: s.for_new,
            for_replies: s.for_replies,
        }
    }
}

impl SignatureInfo {
    pub(crate) fn to_core(&self) -> Signature {
        Signature {
            id: self.id,
            account: AccountId(self.account_id),
            label: self.label.clone(),
            template: match self.template {
                SignatureTemplate::Minimal => Template::Minimal,
                SignatureTemplate::Classic => Template::Classic,
                SignatureTemplate::Monogram => Template::Monogram,
                SignatureTemplate::Logo => Template::Logo,
            },
            name: self.name.clone(),
            role: self.role.clone(),
            company: self.company.clone(),
            phone: self.phone.clone(),
            website: self.website.clone(),
            accent: match self.accent {
                SignatureAccent::Blue => Accent::Blue,
                SignatureAccent::Black => Accent::Black,
                SignatureAccent::Terracotta => Accent::Terracotta,
            },
            logo: self
                .logo
                .as_deref()
                .and_then(|data| signature::shrink_logo(data).ok()),
            for_new: self.for_new,
            for_replies: self.for_replies,
        }
    }
}

pub(crate) fn shrink_signature_logo(data: Vec<u8>) -> Result<Vec<u8>, EngineError> {
    signature::shrink_logo(&data)
        .map(|l| l.data)
        .map_err(|e| match e {
            signature::LogoError::NotAnImage => {
                EngineError::new(ErrorKind::NotAnImage, e.to_string())
            }
            signature::LogoError::TooBig => EngineError::new(ErrorKind::TooBig, e.to_string()),
        })
}
