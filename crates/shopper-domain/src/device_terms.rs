//! What the terms of each store say about reading it with an account, and the
//! yes of the person who owns that account. A device reads no store without
//! both: nobody can agree to what was not shown.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::devices::Need;
use crate::ids::{DeviceId, PersonId, SourceId};

/// The terms of a store as they were read, in the words of the pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreTerms {
    pub app: &'static str,
    /// The day they were read. A later reading is another text: a yes given to
    /// this one does not hold for it.
    pub read_on: &'static str,
    pub says: &'static [&'static str],
    /// What could not be read, so that the person reads it alone.
    pub not_read: Option<&'static str>,
    pub risk: &'static str,
    /// Where the store publishes them.
    pub address: &'static str,
}

pub const SHIPPED_TERMS: &[StoreTerms] = &[
    StoreTerms {
        app: "mercado-livre",
        read_on: "2026-12-30",
        says: &[
            "Os termos do programa de desenvolvedores proíbem robô, spider ou raspagem para chegar ao site ou ao conteúdo dele (item 7.6).",
            "A saída que eles dão é uma autorização da loja por escrito (itens 5.1 e 5.4). Não há nenhuma registrada aqui.",
        ],
        not_read: Some(
            "Os termos gerais de uso, porque a página da loja recusou a leitura. Quem os comenta diz que uma cláusula proíbe o uso automatizado sem autorização, também na parte que pede login. Leia-os antes de decidir.",
        ),
        risk: "A loja pode suspender ou restringir a conta, com as compras, as vendas e a reputação dela. A chance é de média a alta. Não se sabe se isso atinge a conta de pagamentos ligada a ela.",
        address: "https://www.mercadolivre.com.br/ajuda/termos-e-condicoes-gerais-de-uso_1409",
    },
    StoreTerms {
        app: "aliexpress",
        read_on: "2026-12-30",
        says: &[
            "É proibida a coleta sistemática de conteúdo, por robô ou à mão, sem permissão escrita (item 3.2(a)).",
            "Atividade automática, ou a suspeita dela, é descumprimento dos termos (item 6.3(f)).",
            "A conta não pode ser compartilhada (item 4.3).",
        ],
        not_read: Some("Cerca de um quinto do texto, no fim da página."),
        risk: "A loja pode suspender a conta e as ligadas a ela, e cancelar pedidos (item 6.2(a)). A chance é média.",
        address: "https://terms.alicdn.com/legal-agreement/terms/suit_bu1_aliexpress/suit_bu1_aliexpress202204182115_66077.html",
    },
];

/// Why a store stopped, and on which device. No clock ends it: only the
/// person does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub need: Need,
    pub device_id: DeviceId,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

/// The yes of one person for one store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreConsent {
    pub person_id: PersonId,
    pub app: SourceId,
    /// Which reading of the terms the person saw.
    pub terms_read_on: String,
    pub given_at: OffsetDateTime,
    pub stop: Option<Stop>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_terms_shown_say_what_was_read_when_and_where() {
        for terms in SHIPPED_TERMS {
            assert!(SourceId::parse(terms.app).is_ok());
            assert_eq!(terms.read_on.len(), 10, "{}", terms.app);
            assert!(!terms.says.is_empty() && !terms.risk.is_empty());
            assert!(terms.address.starts_with("https://"));
        }
    }
}
