export function getServerSideProps() { return { props: { greeting: process.env.GREETING || "hello" } }; }
export default function Home({ greeting }) { return <main>preview-next {greeting}</main>; }
