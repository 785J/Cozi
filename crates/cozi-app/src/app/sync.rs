use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use cozi_core::{ImageKey, ImageKind, MediaKind, Shelf, TitleSummary};
use cozi_theme::ThemeTokens;
use cozi_ui::*;
use slint::{Image, ModelRc, VecModel};

use super::controller::{
    AppState, detail_metadata, external_rating, hero_metadata, hero_overview, image_key,
    logo_image_key, onboarding_content_choices, onboarding_country_choices,
    onboarding_genre_choices, onboarding_language_choices, onboarding_person_image_key,
    onboarding_title_image_key,
};
use super::pages;
use super::preferences::ImageQuality;

const HOME_PREVIEW_ITEM_LIMIT: usize = 24;
const CATALOG_RAIL_ITEM_LIMIT: usize = 20;

impl AppState {
    pub(super) fn sync(&mut self, ui: &MainWindow) {
        let shelves = self.shelves_for_page();
        let genre_loading = self
            .genre_filter
            .as_ref()
            .is_some_and(|(kind, _, _, result)| {
                self.kind_for_page() == Some(*kind) && result.is_none()
            });
        let catalog_page = self.active_page == "Home"
            || self.kind_for_page().is_some()
            || self.active_page == "Trending";
        let anime_catalog_loading = self.active_page == "Anime"
            && shelves.is_empty()
            && (self.anime_base_catalog_request.is_some() || self.anime_catalog_request.is_some());
        let provider_catalog_loading = self.active_page == "Home"
            && self.selected_watch_provider.is_some()
            && self.provider_catalog_request.is_some();
        let content_loading = anime_catalog_loading
            || (shelves.is_empty()
                && (genre_loading
                    || provider_catalog_loading
                    || (catalog_page && self.home_request.is_some())));
        ui.set_content_loading(content_loading);
        let slides = self.hero_slides();
        let active_index = self.hero_index.checked_rem(slides.len()).unwrap_or(0);
        let preview_source: &[Shelf] = if self.active_page != "Home" {
            &[]
        } else if self.selected_watch_provider.is_some() {
            shelves.as_slice()
        } else if self
            .home
            .shelves
            .iter()
            .any(|shelf| shelf.key.0.contains("trending"))
        {
            self.home.shelves.as_ref()
        } else {
            shelves.as_slice()
        };
        let mut preview_ids = HashSet::new();
        let preview_items = preview_source
            .iter()
            .flat_map(|shelf| shelf.items.iter())
            .filter(|item| preview_ids.insert(item.id))
            .take(HOME_PREVIEW_ITEM_LIMIT)
            .cloned()
            .collect::<Vec<_>>();

        if let Some(item) = slides.get(active_index) {
            if let Some(key) = image_key(item, ImageKind::Backdrop, "w780") {
                self.request_image(key);
            }
            if let Some(key) = image_key(item, ImageKind::Backdrop, "original") {
                self.request_image(key);
            }
        }

        let provider_image_keys = self
            .watch_providers
            .iter()
            .filter_map(|provider| {
                provider.logo_path.as_ref().map(|path| ImageKey {
                    provider: cozi_core::ProviderId::Tmdb,
                    path: path.clone(),
                    kind: ImageKind::ProviderLogo,
                    size_bucket: "w92".to_string(),
                })
            })
            .collect::<Vec<_>>();
        for key in provider_image_keys {
            self.request_image(key);
        }

        if self.watch_provider_model.is_none() {
            let provider_models = self
                .watch_providers
                .iter()
                .map(|provider| {
                    let image_key = provider.logo_path.as_ref().map(|path| ImageKey {
                        provider: cozi_core::ProviderId::Tmdb,
                        path: path.clone(),
                        kind: ImageKind::ProviderLogo,
                        size_bucket: "w92".to_string(),
                    });
                    let logo = image_key.as_ref().and_then(|key| self.images.get(key));
                    WatchProviderModel {
                        id: provider.id as i32,
                        name: provider.name.clone().into(),
                        has_logo: logo.is_some(),
                        logo: logo.unwrap_or_default(),
                    }
                })
                .collect::<Vec<_>>();
            let model = Rc::new(VecModel::from(provider_models));
            ui.set_watch_providers(ModelRc::new(model.clone()));
            self.watch_provider_model = Some(model);
        }
        ui.set_selected_watch_provider(
            self.selected_watch_provider
                .as_ref()
                .map(|provider| provider.id as i32)
                .unwrap_or_default(),
        );

        for shelf in &shelves {
            for item in shelf.items.iter().take(CATALOG_RAIL_ITEM_LIMIT) {
                if let Some(key) = image_key(item, ImageKind::Poster, self.poster_size_bucket()) {
                    self.request_image(key);
                }
                if self.landscape_cards
                    && let Some(key) = image_key(item, ImageKind::Backdrop, "w780")
                {
                    self.request_image(key);
                }
            }
        }
        for item in slides.iter().take(5) {
            if let Some(key) = image_key(item, ImageKind::Backdrop, "w780") {
                self.request_image(key);
            }
        }
        for item in &preview_items {
            if let Some(key) = image_key(item, ImageKind::Backdrop, "w500") {
                self.request_image(key);
            }
        }

        if !slides.is_empty() {
            for index in [active_index, (active_index + 1) % slides.len()] {
                if let Some(key) = image_key(&slides[index], ImageKind::Backdrop, "original") {
                    self.request_image(key);
                }
                self.request_details(slides[index].id, false);
            }
        }
        self.retain_active_hero_images(&slides, active_index, &preview_items);

        let shelf_models = shelves
            .iter()
            .map(|shelf| {
                let items = shelf
                    .items
                    .iter()
                    .take(CATALOG_RAIL_ITEM_LIMIT)
                    .map(|item| self.media_model(item, false))
                    .collect::<Vec<_>>();
                ShelfModel {
                    key: shelf.key.0.clone().into(),
                    title: shelf.title.clone().into(),
                    items: ModelRc::new(VecModel::from(items)),
                }
            })
            .collect::<Vec<_>>();
        ui.set_shelves(ModelRc::new(VecModel::from(shelf_models)));

        let search_items = self
            .search_results
            .iter()
            .filter(|item| match self.search_filter.as_str() {
                "Films" => item.kind == MediaKind::Movie,
                "Series" => item.kind == MediaKind::Series,
                "Anime" => item.primary_provider == cozi_core::ProviderId::AniList,
                _ => true,
            })
            .take(20)
            .cloned()
            .collect::<Vec<_>>();
        let popular_items = self
            .home
            .shelves
            .iter()
            .find(|shelf| shelf.key.0.contains("trending"))
            .map(|shelf| shelf.items.iter().take(8).cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let recent_items = self.recently_viewed.clone();
        for item in search_items
            .iter()
            .chain(popular_items.iter())
            .chain(recent_items.iter())
        {
            if let Some(key) = image_key(item, ImageKind::Poster, self.poster_size_bucket()) {
                self.request_image(key);
            }
        }
        let to_search_model = |controller: &mut Self, item: &TitleSummary| {
            let mut model = controller.media_model(item, false);
            model.landscape = false;
            model
        };
        ui.set_search_results(ModelRc::new(VecModel::from(
            search_items
                .iter()
                .map(|item| to_search_model(self, item))
                .collect::<Vec<_>>(),
        )));
        ui.set_popular_titles(ModelRc::new(VecModel::from(
            popular_items
                .iter()
                .map(|item| to_search_model(self, item))
                .collect::<Vec<_>>(),
        )));
        ui.set_popular_loading(self.home_request.is_some() && popular_items.is_empty());
        ui.set_recently_viewed(ModelRc::new(VecModel::from(
            recent_items
                .iter()
                .map(|item| to_search_model(self, item))
                .collect::<Vec<_>>(),
        )));
        ui.set_recent_searches(ModelRc::new(VecModel::from(
            self.recent_searches
                .iter()
                .cloned()
                .map(slint::SharedString::from)
                .collect::<Vec<_>>(),
        )));
        ui.set_search_query(self.search_query.clone().into());
        ui.set_search_loading(self.search_loading);
        ui.set_search_filter(self.search_filter.clone().into());

        let continue_items = preview_items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let image_key = image_key(item, ImageKind::Backdrop, "w500");
                let image_loading = image_key
                    .as_ref()
                    .is_some_and(|key| self.requested_images.contains(key));
                let image = image_key
                    .and_then(|key| self.images.get(&key))
                    .unwrap_or_default();
                let logo = self
                    .title_details
                    .get(&item.id)
                    .and_then(|details| logo_image_key(details.as_ref()))
                    .and_then(|key| self.images.get(&key));
                let minutes_left = 94 - (index % 5) * 11;

                ContinueSummary {
                    id: item.id.0.to_string().into(),
                    title: item.title.clone().into(),
                    has_logo: logo.is_some(),
                    logo: logo.unwrap_or_default(),
                    subtitle: format!("{minutes_left} min left").into(),
                    image,
                    progress: 0.35 + (index % 5) as f32 * 0.1,
                    has_progress: true,
                    image_loading,
                }
            })
            .collect::<Vec<_>>();
        ui.set_continue_items(ModelRc::new(VecModel::from(continue_items)));

        let featured = slides.get(active_index);
        ui.set_has_featured(featured.is_some());
        if let Some(item) = featured {
            ui.set_featured_item(self.media_model(item, true));
            let backdrop = image_key(item, ImageKind::Backdrop, "original")
                .and_then(|key| self.images.get(&key))
                .or_else(|| {
                    image_key(item, ImageKind::Backdrop, "w780")
                        .and_then(|key| self.images.get(&key))
                });
            ui.set_has_hero_backdrop(backdrop.is_some());
            ui.set_hero_backdrop(backdrop.unwrap_or_default());
            let logo = self
                .title_details
                .get(&item.id)
                .and_then(|details| logo_image_key(details))
                .and_then(|key| self.images.get(&key));
            ui.set_has_hero_logo(logo.is_some());
            ui.set_hero_logo(logo.unwrap_or_default());
            let previous = if self.transition_title == Some(item.id) {
                self.previous_hero_backdrop.clone()
            } else {
                None
            };
            ui.set_has_previous_hero_backdrop(previous.is_some());
            ui.set_previous_hero_backdrop(previous.unwrap_or_default());
        } else {
            ui.set_featured_item(MediaSummary::default());
            ui.set_has_hero_backdrop(false);
            ui.set_hero_backdrop(Image::default());
            ui.set_has_hero_logo(false);
            ui.set_hero_logo(Image::default());
            ui.set_has_previous_hero_backdrop(false);
            ui.set_previous_hero_backdrop(Image::default());
        }
        ui.set_active_slide(active_index as i32);
        ui.set_total_slides(slides.len().max(1) as i32);
        ui.set_hero_transition_id(self.hero_index as i32);
        ui.set_slide_indicators(ModelRc::new(VecModel::from(
            (0..slides.len())
                .map(|index| index == active_index)
                .collect::<Vec<_>>(),
        )));

        self.sync_page_properties(ui, !slides.is_empty() || (catalog_page && content_loading));
        let selected_details = self
            .selected_detail
            .and_then(|id| self.title_details.get(&id));
        let selected_anime = self.selected_detail.and_then(|id| self.anime_summary(id));
        ui.set_has_detail(selected_details.is_some() || selected_anime.is_some());
        ui.set_details_loading(self.selected_detail.is_some_and(|id| {
            self.detail_requests
                .values()
                .any(|(requested, _)| *requested == id)
        }));
        ui.set_detail_title(
            selected_details
                .map(|details| details.summary.title.clone())
                .or_else(|| selected_anime.map(|item| item.title.clone()))
                .unwrap_or_default()
                .into(),
        );
        ui.set_detail_metadata(
            selected_details
                .map(|details| detail_metadata(details.as_ref()))
                .or_else(|| {
                    selected_anime.map(|item| {
                        item.year
                            .map(|year| format!("{year}  ·  Anime"))
                            .unwrap_or_else(|| "Anime".to_string())
                    })
                })
                .unwrap_or_default()
                .into(),
        );
        ui.set_detail_genres(
            selected_details
                .map(|details| details.genres.join("  ·  "))
                .unwrap_or_default()
                .into(),
        );
        ui.set_detail_overview(
            selected_details
                .map(|details| details.summary.overview.clone())
                .or_else(|| selected_anime.map(|item| item.overview.clone()))
                .unwrap_or_default()
                .into(),
        );
        ui.set_detail_cast(
            selected_details
                .map(|details| {
                    details
                        .credits
                        .iter()
                        .take(8)
                        .map(|credit| credit.name.as_str())
                        .collect::<Vec<_>>()
                        .join("  ·  ")
                })
                .unwrap_or_default()
                .into(),
        );
        ui.set_status_text(self.home.status.clone().unwrap_or_default().into());
        ui.set_has_status(self.home.status.is_some());
        let selected_genre = if self.active_page == "Anime" {
            self.anime_genre_filter.clone().unwrap_or_default()
        } else {
            self.genre_filter
                .as_ref()
                .filter(|(kind, _, _, _)| self.kind_for_page() == Some(*kind))
                .map(|(_, id, _, _)| id.to_string())
                .unwrap_or_default()
        };
        ui.set_selected_genre(selected_genre.into());
        ui.set_genres(ModelRc::new(VecModel::from(self.genre_options())));
        ui.set_onboarding_step(self.onboarding_step);
        ui.set_onboarding_countries(ModelRc::new(VecModel::from(onboarding_country_choices(
            &self.onboarding_profile.country,
        ))));
        ui.set_onboarding_languages(ModelRc::new(VecModel::from(onboarding_language_choices(
            &self.onboarding_profile.languages,
        ))));
        ui.set_onboarding_content_types(ModelRc::new(VecModel::from(onboarding_content_choices(
            &self.onboarding_profile.content_types,
        ))));
        ui.set_onboarding_genres(ModelRc::new(VecModel::from(onboarding_genre_choices(
            &self.onboarding_profile.favorite_genres,
        ))));

        if self.active_page == "Onboarding" {
            let person_image_keys = self
                .onboarding_people
                .iter()
                .chain(self.onboarding_search_people.iter())
                .take(36)
                .filter_map(onboarding_person_image_key)
                .collect::<Vec<_>>();
            for key in person_image_keys {
                self.request_image(key);
            }
            let title_image_keys = self
                .onboarding_titles
                .iter()
                .take(24)
                .filter_map(onboarding_title_image_key)
                .collect::<Vec<_>>();
            for key in title_image_keys {
                self.request_image(key);
            }
        }

        let selected_people = self.onboarding_profile.favorite_person_ids.clone();
        let mut suggested_person_models = Vec::with_capacity(self.onboarding_people.len());
        for person in self.onboarding_people.clone() {
            let image_key = onboarding_person_image_key(&person);
            let profile = image_key.as_ref().and_then(|key| self.images.get(key));
            let has_profile = profile.is_some();
            let profile_loading = !has_profile
                && image_key
                    .as_ref()
                    .is_some_and(|key| self.requested_images.contains(key));
            let initials = person
                .name
                .split_whitespace()
                .filter_map(|part| part.chars().next())
                .take(2)
                .collect::<String>();
            suggested_person_models.push(OnboardingPersonOption {
                id: person.id.to_string().into(),
                name: person.name.clone().into(),
                department: person.department.clone().into(),
                initials: initials.into(),
                profile: profile.unwrap_or_default(),
                has_profile,
                profile_loading,
                selected: selected_people.contains(&person.id),
            });
        }

        let mut search_person_models = Vec::with_capacity(self.onboarding_search_people.len());
        for person in self.onboarding_search_people.clone() {
            let image_key = onboarding_person_image_key(&person);
            let profile = image_key.as_ref().and_then(|key| self.images.get(key));
            let has_profile = profile.is_some();
            let profile_loading = !has_profile
                && image_key
                    .as_ref()
                    .is_some_and(|key| self.requested_images.contains(key));
            let initials = person
                .name
                .split_whitespace()
                .filter_map(|part| part.chars().next())
                .take(2)
                .collect::<String>();
            search_person_models.push(OnboardingPersonOption {
                id: person.id.to_string().into(),
                name: person.name.clone().into(),
                department: person.department.clone().into(),
                initials: initials.into(),
                profile: profile.unwrap_or_default(),
                has_profile,
                profile_loading,
                selected: selected_people.contains(&person.id),
            });
        }

        let selected_titles = self.onboarding_profile.seed_media_ids.clone();
        let mut title_models = Vec::with_capacity(self.onboarding_titles.len().min(24));
        for title in self.onboarding_titles.iter().take(24) {
            let image_key = onboarding_title_image_key(title);
            let poster = image_key.as_ref().and_then(|key| self.images.get(key));
            let has_poster = poster.is_some();
            let poster_loading = !has_poster
                && image_key
                    .as_ref()
                    .is_some_and(|key| self.requested_images.contains(key));
            let selected = selected_titles
                .iter()
                .any(|id| id.id == title.id && id.media_type == title.media_type);
            let detail = [
                title.year.map(|year| year.to_string()),
                title.original_language.clone(),
                title.vote_average.map(|rating| format!("{rating:.1}")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  ·  ");
            title_models.push(OnboardingTitleOption {
                id: title.id.to_string().into(),
                media_type: title.media_type.as_db_str().into(),
                title: title.title.clone().into(),
                detail: detail.into(),
                poster: poster.unwrap_or_default(),
                has_poster,
                poster_loading,
                selected,
                outside_preferences: title.outside_preferences,
            });
        }
        ui.set_onboarding_people(ModelRc::new(VecModel::from(suggested_person_models)));
        ui.set_onboarding_search_people(ModelRc::new(VecModel::from(search_person_models)));
        ui.set_onboarding_titles(ModelRc::new(VecModel::from(title_models)));
        ui.set_onboarding_search_query(self.onboarding_search_query.clone().into());
        ui.set_onboarding_loading(self.onboarding_loading);
        ui.set_onboarding_error(self.onboarding_error.clone().unwrap_or_default().into());
        ui.set_dark_mode(self.system_dark);
        apply_theme(ui, self.system_dark);
        ui.set_follows_system(self.follows_system);
        ui.set_landscape_cards(self.landscape_cards);
        ui.set_image_quality_high(self.preferences.image_quality == ImageQuality::High);
        ui.set_cache_stats(self.cache_stats.clone().into());
        ui.set_tmdb_key_configured(self.configured_secrets.contains("TMDB_API_KEY"));
        ui.set_tmdb_backup_configured(self.configured_secrets.contains("TMDB_API_KEY_BACKUP"));
        ui.set_trakt_key_configured(self.configured_secrets.contains("TRAKT_CLIENT_ID"));
        ui.set_mdblist_key_configured(self.configured_secrets.contains("MDBLIST_API_KEY"));
        ui.set_tvdb_key_configured(self.configured_secrets.contains("TVDB_API_KEY"));
        ui.set_fanart_key_configured(self.configured_secrets.contains("FANART_API_KEY"));
        ui.set_omdb_key_configured(self.configured_secrets.contains("OMDB_API_KEY"));
        ui.set_anilist_key_configured(self.configured_secrets.contains("ANILIST_CLIENT_ID"));
        ui.set_worker_threads(self.preferences.worker_threads as i32);
        ui.set_bitmap_ram_cap_mib(self.preferences.bitmap_ram_cap_mib as i32);
        ui.set_search_shortcut_enabled(self.preferences.search_shortcut_enabled);
        ui.set_active_page(self.active_page.clone().into());
        if let Some(message) = self.toast_message.take() {
            ui.set_toast_message(message.into());
        }
    }
    pub(super) fn sync_page_properties(&self, ui: &MainWindow, has_featured: bool) {
        let spec = pages::spec(&self.active_page);
        ui.set_page_title(spec.title.into());
        ui.set_page_description(spec.description.into());
        ui.set_empty_title(spec.empty_title.into());
        ui.set_empty_description(spec.empty_description.into());
        ui.set_heading_top(if has_featured { 12.0_f32 } else { 72.0_f32 }.into());
    }
    pub(super) fn media_model(&mut self, item: &TitleSummary, featured: bool) -> MediaSummary {
        let poster_key = (!featured)
            .then(|| image_key(item, ImageKind::Poster, self.poster_size_bucket()))
            .flatten();
        let poster = poster_key.as_ref().and_then(|key| self.images.get(key));
        let poster_loading = poster.is_none()
            && poster_key
                .as_ref()
                .is_some_and(|key| self.requested_images.contains(key));
        let backdrop_key = if featured {
            image_key(item, ImageKind::Backdrop, "original")
        } else if self.landscape_cards {
            image_key(item, ImageKind::Backdrop, "w780")
        } else {
            None
        };
        let preview_backdrop = featured
            .then(|| image_key(item, ImageKind::Backdrop, "w780"))
            .flatten()
            .and_then(|key| self.images.get(&key));
        let backdrop = backdrop_key
            .as_ref()
            .and_then(|key| self.images.get(key))
            .or(preview_backdrop);
        let backdrop_loading = backdrop.is_none()
            && backdrop_key
                .as_ref()
                .is_some_and(|key| self.requested_images.contains(key));
        let details = self.title_details.get(&item.id);
        let logo = if featured {
            details
                .and_then(|details| logo_image_key(details))
                .and_then(|key| self.images.get(&key))
        } else {
            None
        };
        let kind_label = match (item.primary_provider, item.kind) {
            (cozi_core::ProviderId::AniList, _) => "Anime",
            (_, MediaKind::Series) => "Series",
            _ => "Movie",
        };
        let subtitle = match item.year {
            Some(year) => format!("{year}  ·  {kind_label}"),
            None => kind_label.to_string(),
        };
        let details_ref = details.map(Arc::as_ref);
        let metadata = hero_metadata(item, details_ref);
        let rating = item
            .vote_average
            .filter(|rating| rating.is_finite() && *rating > 0.0)
            .map(|rating| format!("{rating:.1}"));
        let tmdb_rating = (item.primary_provider == cozi_core::ProviderId::Tmdb)
            .then(|| rating.clone())
            .flatten();
        let anilist_rating = (item.primary_provider == cozi_core::ProviderId::AniList)
            .then(|| rating.clone())
            .flatten();
        let imdb_rating = external_rating(details_ref, "imdb");
        let rt_rating = external_rating(details_ref, "rotten tomatoes");
        let overview = hero_overview(item, details_ref);

        let has_poster = poster.is_some();
        let has_backdrop = backdrop.is_some();
        let has_logo = logo.is_some();
        MediaSummary {
            id: item.id.0.to_string().into(),
            title: item.title.clone().into(),
            subtitle: subtitle.into(),
            kind_label: kind_label.to_uppercase().into(),
            initials: item.title.chars().take(2).collect::<String>().into(),
            has_poster,
            has_backdrop,
            poster_loading,
            backdrop_loading,
            landscape: self.landscape_cards && !featured,
            poster: poster.unwrap_or_default(),
            backdrop: backdrop.unwrap_or_default(),
            logo: logo.unwrap_or_default(),
            has_logo,
            metadata: metadata.into(),
            has_tmdb_rating: tmdb_rating.is_some(),
            tmdb_rating: tmdb_rating.unwrap_or_default().into(),
            has_anilist_rating: anilist_rating.is_some(),
            anilist_rating: anilist_rating.unwrap_or_default().into(),
            has_imdb_rating: imdb_rating.is_some(),
            imdb_rating: imdb_rating.unwrap_or_default().into(),
            has_rt_rating: rt_rating.is_some(),
            rt_rating: rt_rating.unwrap_or_default().into(),
            overview: overview.into(),
        }
    }
}

fn apply_theme(ui: &MainWindow, dark: bool) {
    let tokens = ThemeTokens::for_mode(dark);
    let theme = ui.global::<Theme>();
    theme.set_luminous(color_from_rgb(tokens.luminous));
    theme.set_bgCanvas(color_from_rgb(tokens.bg_canvas));
    theme.set_bgSurface(color_from_rgb(tokens.bg_surface));
    theme.set_bgElevated(color_from_rgb(tokens.bg_elevated));
    theme.set_borderSubtle(color_from_rgb(tokens.border_subtle));
    theme.set_textPrimary(color_from_rgb(tokens.text_primary));
    theme.set_textSecondary(color_from_rgb(tokens.text_secondary));
    theme.set_accentPrimary(color_from_rgb(tokens.accent_primary));
    theme.set_accentHover(color_from_rgb(tokens.accent_hover));
    theme.set_accentDeep(color_from_rgb(tokens.accent_deep));
    theme.set_accentWarm(color_from_rgb(tokens.accent_warm));
}

fn color_from_rgb(rgb: u32) -> slint::Color {
    slint::Color::from_rgb_u8(
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
    )
}
