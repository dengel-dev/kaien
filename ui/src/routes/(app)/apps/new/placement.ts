export type Architecture = 'amd64' | 'arm64';
export type Currency = 'EUR' | 'USD' | 'GBP';
export type FleetHost = { id: string; name: string; sample?: { metrics?: { architecture?: Architecture | null } } | null };
export type OfferInput = { id: string; region: string; base: string; extra: string; traffic: string };
export type PlacementInput = {
	app: { name: string; domain: string; image: string; tag: string; port: number };
	demand: { memory_mb: number; disk_gb: number; cpu_percent: number; architecture: Architecture; region: string };
	currency: Currency;
	offers: OfferInput[];
};
export type PlacementReview = {
	review: string | null;
	hosts: { id: string; name: string; reason: string | null; added: number | null; total: number | null; warning: string | null }[];
	recommended: string | null;
	tied: boolean;
	incomplete: boolean;
};

// Parse decimal text directly to avoid rounding binary floating point amounts.
export function moneyCents(value: string): number | null {
	const text = value.trim();
	if (!text) return null;
	if (!/^\d+(?:\.\d{1,2})?$/.test(text)) throw new Error('Enter costs with up to two decimal places.');
	const [major, fraction = ''] = text.split('.');
	const cents = Number(major) * 100 + Number(fraction.padEnd(2, '0'));
	if (!Number.isSafeInteger(cents)) throw new Error('Cost is too large.');
	return cents;
}

export function placementRequest(input: PlacementInput) {
	const { app, demand } = input;
	if (!Number.isInteger(app.port) || app.port < 1 || app.port > 65535)
		throw new Error('Enter a valid container port.');
	if (!Number.isSafeInteger(demand.memory_mb) || demand.memory_mb < 1 ||
		!Number.isSafeInteger(demand.disk_gb) || demand.disk_gb < 1 ||
		!Number.isInteger(demand.cpu_percent) || demand.cpu_percent < 1 || demand.cpu_percent > 90)
		throw new Error('Enter positive memory and disk values and a CPU percentage from 1 to 90.');
	return {
		app: { ...app, name: app.name.trim(), domain: app.domain.trim(), image: app.image.trim(), tag: app.tag.trim() },
		demand: { ...demand, region: demand.region.trim() },
		currency: input.currency,
		offers: input.offers.map(({ id, region, base, extra, traffic }) => ({
			id, region: region.trim(), base: moneyCents(base), extra: moneyCents(extra), traffic: moneyCents(traffic)
		}))
	};
}

export function formatCost(cents: number | null, currency: Currency): string {
	if (cents === null) return 'Unknown';
	return new Intl.NumberFormat(undefined, { style: 'currency', currency }).format(cents / 100);
}

// Only explain the controller's choice. Excluded and unpriced servers never set a saving.
export function placementSummary(review: PlacementReview, currency: Currency): string {
	// The API sorts by eligibility, then incremental price.
	const eligible = review.hosts.filter(h => !h.reason && h.added !== null);
	const selected = eligible.find(h => h.id === review.recommended);
	if (!selected || selected.added === null) return '';
	const next = eligible.find(h => h.id !== selected.id)?.added;
	const extra = selected.added === 0 ? 'No added cost' : formatCost(selected.added, currency) + ' extra';
	const headline = selected.name + ' · ' + extra + ' per month';
	if (next == null) return headline + '. Only one eligible server has a complete price.';
	if (review.tied || next <= selected.added) return headline + '. The lowest extra cost is tied.';
	return headline + '. ' + formatCost(next - selected.added, currency) + ' less than the next eligible estimate.';
}

export function missingCosts(offer?: OfferInput): string {
	if (!offer) return 'Fleet changed. Reload the server list and compare again.';
	const missing = [];
	if (!offer.extra.trim()) missing.push('extra monthly cost');
	if (!offer.traffic.trim()) missing.push('traffic cost');
	if (!missing.length) return '';
	return 'Enter ' + missing.join(' and ') + ' to rank this server. Use 0 only for a known zero.';
}
