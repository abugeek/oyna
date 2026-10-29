import React from 'react';
import { SearchIcon, ScanIcon, PlusIcon, GridIcon, ListIcon } from '../design/icons';
import { tokens } from '../design/tokens';
import { useI18n } from '../design/i18n';

export type DeviceFilter = 'all' | 'macos' | 'windows';
export type ViewMode = 'grid' | 'list';

interface DeviceToolbarProps {
  searchQuery: string;
  onSearchChange: (query: string) => void;
  filter: DeviceFilter;
  onFilterChange: (filter: DeviceFilter) => void;
  viewMode: ViewMode;
  onViewModeChange: (mode: ViewMode) => void;
  scanning: boolean;
  onScan: () => void;
  onAddDevice: () => void;
  onDirectConnectSubmit: (target: string) => void;
}

export const DeviceToolbar: React.FC<DeviceToolbarProps> = ({
  searchQuery,
  onSearchChange,
  filter,
  onFilterChange,
  viewMode,
  onViewModeChange,
  scanning,
  onScan,
  onAddDevice,
  onDirectConnectSubmit,
}) => {
  const { t } = useI18n();

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter' && searchQuery.trim()) {
      onDirectConnectSubmit(searchQuery.trim());
    }
  };

  const filterOptions: { id: DeviceFilter; label: string }[] = [
    { id: 'all', label: t.devices.filterAll },
    { id: 'macos', label: t.devices.filterMac },
    { id: 'windows', label: t.devices.filterWindows },
  ];

  return (
    <div
      style={{
        display: 'flex',
        flexDirection: 'column',
        gap: tokens.spacing.sm,
        marginBottom: tokens.spacing.lg,
      }}
    >
      {/* Search & Actions Bar */}
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: tokens.spacing.sm,
          flexWrap: 'wrap',
        }}
      >
        {/* Search / Direct-connect Input */}
        <div
          style={{
            position: 'relative',
            flex: '1 1 320px',
            maxWidth: 540,
          }}
        >
          <span
            style={{
              position: 'absolute',
              left: 11,
              top: '50%',
              transform: 'translateY(-50%)',
              color: tokens.colors.textMuted,
              display: 'flex',
              alignItems: 'center',
              pointerEvents: 'none',
            }}
          >
            <SearchIcon size={14} />
          </span>
          <input
            type="text"
            value={searchQuery}
            onChange={(e) => onSearchChange(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder={t.devices.searchPlaceholder}
            style={{
              width: '100%',
              backgroundColor: tokens.colors.bgSurface,
              border: `1px solid ${tokens.colors.borderDefault}`,
              borderRadius: tokens.radius.sm,
              padding: '8px 12px 8px 34px',
              fontSize: 13,
              color: tokens.colors.textPrimary,
              outline: 'none',
              transition: 'border-color 0.15s ease',
            }}
          />
        </div>

        {/* Toolbar Controls */}
        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          {/* View Mode Toggle */}
          <div
            style={{
              display: 'flex',
              backgroundColor: tokens.colors.bgSurface,
              border: `1px solid ${tokens.colors.borderDefault}`,
              borderRadius: tokens.radius.sm,
              padding: 2,
            }}
          >
            <button
              type="button"
              onClick={() => onViewModeChange('grid')}
              style={{
                background: viewMode === 'grid' ? tokens.colors.bgSurfaceActive : 'transparent',
                border: 'none',
                color: viewMode === 'grid' ? tokens.colors.textPrimary : tokens.colors.textMuted,
                borderRadius: tokens.radius.xs,
                padding: '5px 8px',
                cursor: 'pointer',
                display: 'flex',
                alignItems: 'center',
              }}
              title="Grid View"
            >
              <GridIcon size={14} />
            </button>
            <button
              type="button"
              onClick={() => onViewModeChange('list')}
              style={{
                background: viewMode === 'list' ? tokens.colors.bgSurfaceActive : 'transparent',
                border: 'none',
                color: viewMode === 'list' ? tokens.colors.textPrimary : tokens.colors.textMuted,
                borderRadius: tokens.radius.xs,
                padding: '5px 8px',
                cursor: 'pointer',
                display: 'flex',
                alignItems: 'center',
              }}
              title="List View"
            >
              <ListIcon size={14} />
            </button>
          </div>

          {/* Rescan Button */}
          <button
            type="button"
            onClick={onScan}
            disabled={scanning}
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: 6,
              backgroundColor: tokens.colors.bgSurface,
              border: `1px solid ${tokens.colors.borderDefault}`,
              borderRadius: tokens.radius.sm,
              color: tokens.colors.textSecondary,
              padding: '7px 12px',
              fontSize: 12,
              fontWeight: 500,
              cursor: scanning ? 'not-allowed' : 'pointer',
              opacity: scanning ? 0.7 : 1,
            }}
          >
            <ScanIcon size={13} />
            <span>{scanning ? t.nav.scanning : t.devices.rescan}</span>
          </button>

          {/* Add Device Button */}
          <button
            type="button"
            onClick={onAddDevice}
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: 6,
              backgroundColor: tokens.colors.accent,
              border: 'none',
              borderRadius: tokens.radius.sm,
              color: '#ffffff',
              padding: '7px 14px',
              fontSize: 12,
              fontWeight: 600,
              cursor: 'pointer',
            }}
          >
            <PlusIcon size={13} color="#ffffff" />
            <span>{t.nav.addDevice}</span>
          </button>
        </div>
      </div>

      {/* Filter Tabs */}
      <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
        {filterOptions.map((opt) => {
          const active = filter === opt.id;
          return (
            <button
              key={opt.id}
              type="button"
              onClick={() => onFilterChange(opt.id)}
              style={{
                backgroundColor: active ? tokens.colors.bgSurfaceActive : 'transparent',
                color: active ? tokens.colors.textPrimary : tokens.colors.textMuted,
                border: active ? `1px solid ${tokens.colors.borderHover}` : '1px solid transparent',
                borderRadius: tokens.radius.pill,
                padding: '4px 12px',
                fontSize: 12,
                fontWeight: active ? 600 : 500,
                cursor: 'pointer',
                transition: 'all 0.12s ease',
              }}
            >
              {opt.label}
            </button>
          );
        })}
      </div>
    </div>
  );
};
