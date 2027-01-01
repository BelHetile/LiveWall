use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum WorkshopView {
    #[default]
    All,
    Subscribed,
    Favorites,
    Following,
    Friends,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum WorkshopSort {
    #[default]
    Popular,
    TopRated,
    Recent,
    Updated,
    Subscribed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum WorkshopSpan {
    Today,
    #[default]
    Week,
    Month,
    Year,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum WorkshopType {
    Scene,
    Video,
    Web,
    Preset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum WorkshopRating {
    Everyone,
    Questionable,
    Mature,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct WorkshopQuery {
    pub view: WorkshopView,
    pub text: String,
    pub types: Vec<WorkshopType>,
    pub genres: Vec<String>,
    pub resolutions: Vec<String>,
    pub ratings: Vec<WorkshopRating>,
    pub features: Vec<String>,
    pub sort: WorkshopSort,
    pub span: WorkshopSpan,
    pub page: u32,
}

impl Default for WorkshopQuery {
    fn default() -> Self {
        return Self {
            view: WorkshopView::default(),
            text: String::new(),
            types: Vec::new(),
            genres: Vec::new(),
            resolutions: Vec::new(),
            ratings: vec![WorkshopRating::Everyone],
            features: Vec::new(),
            sort: WorkshopSort::default(),
            span: WorkshopSpan::default(),
            page: 1,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_query_shows_popular_wallpapers_for_everyone() {
        let query: WorkshopQuery = serde_json::from_str("{}").expect("query");
        assert_eq!(query, WorkshopQuery::default());
        assert_eq!(query.ratings, [WorkshopRating::Everyone]);
        assert_eq!(query.page, 1);
    }
}
