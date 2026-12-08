function initRegistryFilter(): void {
  const input = document.getElementById('registry-filter');
  if (!(input instanceof HTMLInputElement)) return;
  const rows = Array.from(document.querySelectorAll<HTMLTableRowElement>('tr[data-filter-row]'));
  const normalize = (value: string) =>
    value
      .normalize('NFD')
      .replace(/[\u0300-\u036f]/g, '')
      .replace(/đ/g, 'd')
      .replace(/Đ/g, 'D')
      .toLowerCase();

  input.addEventListener('input', () => {
    const query = normalize(input.value.trim());
    for (const row of rows) {
      const hay = normalize(row.dataset.filterRow ?? '');
      row.classList.toggle('hidden', query.length > 0 && !hay.includes(query));
    }
  });
}

if (typeof document !== 'undefined') {
  initRegistryFilter();
}
