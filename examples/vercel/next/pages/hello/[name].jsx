export function getServerSideProps({ params }) { return { props: params }; }
export default function Hello({ name }) { return <main>Welcome {name}</main>; }
