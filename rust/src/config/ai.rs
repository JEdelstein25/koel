//! config/ai.php's `providers`, for the text models koel's assistant uses, and its
//! `conversations` options. The API key comes from the organization's AI settings, not from here.

use std::collections::BTreeMap;

use laravel::config::{Env, Section};

use crate::ai::Lab;

#[derive(Clone, Debug, Section)]
pub struct Ai {
    /// `ai.providers.<lab>.models.text.cheapest`, which replaces the lab's cheapest text model.
    /// PHP reads it from config/ai.php only; here `AI_PROVIDERS_<LAB>_MODELS_TEXT_CHEAPEST` sets
    /// it, such as `AI_PROVIDERS_DEEPSEEK_MODELS_TEXT_CHEAPEST=deepseek-reasoner`.
    #[env(with = cheapest_text_models)]
    pub cheapest_text_models: BTreeMap<Lab, String>,
    /// `ai.conversations.generate_title`: whether a new conversation's title comes from the model
    /// or is the prompt cut to 50 characters. PHP reads it from config/ai.php only, where koel
    /// doesn't set it, so it is on; here `AI_CONVERSATIONS_GENERATE_TITLE` sets it.
    #[env("AI_CONVERSATIONS_GENERATE_TITLE", default = true)]
    pub generate_title: bool,
}

fn cheapest_text_models(env: &Env) -> Option<BTreeMap<Lab, String>> {
    Some(
        Lab::ALL
            .into_iter()
            .filter_map(|lab| {
                let key = format!("AI_PROVIDERS_{}_MODELS_TEXT_CHEAPEST", lab.value().to_uppercase());
                env.get::<String>(&key)
                    .filter(|model| !model.is_empty())
                    .map(|model| (lab, model))
            })
            .collect(),
    )
}
