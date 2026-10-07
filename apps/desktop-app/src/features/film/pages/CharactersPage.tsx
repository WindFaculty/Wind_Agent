import { useState } from "react";
import { Link } from "react-router";
import type { Character } from "../../../shared/types/film";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AssetThumbnail,
  AsyncBoundary,
  EmptyState,
  Icon,
  Input,
  PageHeader,
  Select,
} from "../../../shared/ui";
import { Chip, RoleBadge } from "../components/core/bits";
import { useFilmSelection } from "../state";

export function CharactersPage() {
  const filmId = useFilmSelection();
  const query = useDesktopQuery("film_characters_list", { query: { filmId } });
  const [role, setRole] = useState("all");
  const [search, setSearch] = useState("");

  return (
    <PageContainer wide>
      <PageHeader title="Characters" description="Cast, voices and linked assets for this episode." />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
        isEmpty={(characters: Character[]) => characters.length === 0}
        empty={
          <EmptyState
            icon="users"
            title="No characters"
            description="No cast members have been defined for this film."
          />
        }
      >
        {(characters: Character[]) => {
          const needle = search.trim().toLowerCase();
          const filtered = characters.filter((character) => {
            if (role !== "all" && character.role !== role) return false;
            if (!needle) return true;
            return [character.name, character.description, character.voice ?? ""]
              .join(" ")
              .toLowerCase()
              .includes(needle);
          });

          return (
            <div className="flex flex-col gap-4">
              <div className="flex flex-wrap items-center gap-2">
                <Select
                  aria-label="Filter by role"
                  value={role}
                  onChange={(event) => setRole(event.target.value)}
                  options={[
                    { label: "All roles", value: "all" },
                    { label: "Lead", value: "lead" },
                    { label: "Supporting", value: "supporting" },
                    { label: "Extra", value: "extra" },
                  ]}
                  className="w-44"
                />
                <Input
                  icon="search"
                  aria-label="Search characters"
                  placeholder="Search name, description, voice…"
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                  className="w-72"
                />
                <span className="font-mono text-[10px] text-subtle">
                  {filtered.length}/{characters.length} characters
                </span>
              </div>

              {filtered.length === 0 ? (
                <EmptyState icon="search" title="No characters match" description="Adjust the role filter or search text." />
              ) : (
                <div className="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-3">
                  {filtered.map((character) => (
                    <article
                      key={character.id}
                      className="flex gap-3 rounded-lg border border-line bg-surface-1 p-3.5"
                    >
                      <AssetThumbnail
                        type="character"
                        src={character.thumbnailUrl}
                        name={character.name}
                        size={64}
                      />
                      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                        <div className="flex items-center gap-2">
                          <h3 className="min-w-0 flex-1 truncate text-[13px] font-semibold text-heading">
                            {character.name}
                          </h3>
                          <RoleBadge role={character.role} />
                        </div>
                        <p className="text-[11.5px] leading-relaxed text-muted">{character.description}</p>
                        <div className="flex items-center gap-1.5 text-[11px] text-muted">
                          <Icon name="mic" size={11} className="shrink-0 text-subtle" />
                          {character.voice ?? "no voice assigned"}
                        </div>
                        {character.scenes.length > 0 ? (
                          <div className="flex flex-wrap gap-1.5">
                            {character.scenes.map((scene) => (
                              <Chip key={scene}>{scene}</Chip>
                            ))}
                          </div>
                        ) : null}
                        <div className="mt-0.5 text-[11px]">
                          {character.assetId ? (
                            <Link
                              to={`/assets/${encodeURIComponent(character.assetId)}`}
                              className="inline-flex items-center gap-1 font-mono text-[10.5px] text-accent hover:underline"
                            >
                              <Icon name="link" size={11} />
                              {character.assetId}
                            </Link>
                          ) : (
                            <span className="text-subtle">no linked asset</span>
                          )}
                        </div>
                      </div>
                    </article>
                  ))}
                </div>
              )}
            </div>
          );
        }}
      </AsyncBoundary>
    </PageContainer>
  );
}
