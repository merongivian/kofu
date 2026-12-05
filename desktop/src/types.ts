// Shapes shared between pages (mirrors the Rust add-on types).

export type CatalogEntry = {
  addon_id: string;
  addon_name: string;
  base_url: string;
  ty: string;
  id: string;
  name: string;
  searchable: boolean;
  /** Search-only catalogs aren't browsable; they're used by search. */
  search_required: boolean;
  /** `genre` filter values: genres, years, or sort orders. */
  genres: string[];
  genre_required: boolean;
  pageable: boolean;
  /** Orders the add-on supports via a `sort` extra (first = default). */
  sorts: string[];
  /** Other menus (season, air day, year…): an extra with fixed values. */
  filters: { name: string; options: string[]; required: boolean }[];
};

export type SearchGroup = { catalog: CatalogEntry; metas: MetaPreview[] };

export type MetaPreview = {
  id: string;
  type: string;
  name: string;
  poster?: string | null;
  description?: string | null;
  releaseInfo?: string | null;
};

