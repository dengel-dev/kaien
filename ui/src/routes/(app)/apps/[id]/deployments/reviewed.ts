// A receipt attests a deployment. Only an external client can confirm what the domains serve.
export function receiptOutcome(id: string, result: { receipt_id?: string; verified?: boolean } | null) {
	if (result?.receipt_id !== id) return 'Receipt ID mismatch';
	return result.verified === true ? 'Signature verified' : 'Invalid signature';
}

export function reviewedStep(
	id: string,
	receipts: { id: string }[],
	verifications: Record<string, string>,
) {
	if (!receipts.some(receipt => receipt.id === id)) return 'missing';
	switch (verifications[id]) {
		case undefined: return 'ready';
		case 'Verifying…': return 'checking';
		case 'Signature verified': return 'routes';
		default: return 'blocked';
	}
}
