export async function getServerSideProps({ query, res }) {
  res.setHeader("Cache-Control", "private, no-store");
  const id = Number(query.id);
  if (!Number.isSafeInteger(id) || id < 0) return { notFound: true };
  return { props: { id, revision: process.env.REVISION } };
}
export default function Report({ id, revision }) {
  return (
    <main data-proof={revision + "-" + id}>
      <h1>Order history</h1>
      <ul>
        {Array.from({ length: 24 }, (_, i) => (
          <li key={i}>
            Order {id + i} · {((id + i) * 17) % 1000} cents
          </li>
        ))}
      </ul>
    </main>
  );
}
