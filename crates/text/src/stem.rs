//! Word stemmers: Snowball's algorithms, as Postgres 17 has them.
//!
//! `lang/` is written by `scripts/snowball.py` from what Snowball's own
//! compiler gives; the runtime under it, [`env`], is ours.

mod env;

/// The algorithms. Snowball gives each routine the same shape, whether it
/// needs all of it or not.
#[allow(
    unused_variables,
    clippy::needless_bool,
    clippy::collapsible_if,
    clippy::collapsible_match
)]
mod lang {
    pub(super) mod arabic;
    pub(super) mod armenian;
    pub(super) mod basque;
    pub(super) mod catalan;
    pub(super) mod danish;
    pub(super) mod dutch;
    pub(super) mod english;
    pub(super) mod finnish;
    pub(super) mod french;
    pub(super) mod german;
    pub(super) mod greek;
    pub(super) mod hindi;
    pub(super) mod hungarian;
    pub(super) mod indonesian;
    pub(super) mod irish;
    pub(super) mod italian;
    pub(super) mod lithuanian;
    pub(super) mod nepali;
    pub(super) mod norwegian;
    pub(super) mod portuguese;
    pub(super) mod romanian;
    pub(super) mod russian;
    pub(super) mod serbian;
    pub(super) mod spanish;
    pub(super) mod swedish;
    pub(super) mod tamil;
    pub(super) mod turkish;
    pub(super) mod yiddish;
}

macro_rules! languages {
    ($count:literal: $($name:ident $module:ident)*) => {
        /// A language with a stemmer.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Language {
            $(#[doc = stringify!($name)] $name,)*
        }

        impl Language {
            /// Every language, by name.
            pub const ALL: [Self; $count] = [$(Self::$name),*];

            /// The name, as Postgres writes it.
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$name => stringify!($module),)*
                }
            }

            /// Leaves the stem of a lower-case word in its place, or nothing
            /// if nothing is left of it.
            pub(crate) fn stem(self, word: &mut Vec<u8>) {
                let env = &mut env::Env::new(word);
                match self {
                    $(Self::$name => lang::$module::stem(env),)*
                };
            }
        }
    };
}

languages! { 28:
    Arabic arabic
    Armenian armenian
    Basque basque
    Catalan catalan
    Danish danish
    Dutch dutch
    English english
    Finnish finnish
    French french
    German german
    Greek greek
    Hindi hindi
    Hungarian hungarian
    Indonesian indonesian
    Irish irish
    Italian italian
    Lithuanian lithuanian
    Nepali nepali
    Norwegian norwegian
    Portuguese portuguese
    Romanian romanian
    Russian russian
    Serbian serbian
    Spanish spanish
    Swedish swedish
    Tamil tamil
    Turkish turkish
    Yiddish yiddish
}
