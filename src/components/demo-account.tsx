import { FlaskConicalIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useDemo } from "@/auth/demo";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";

/** The ready-made account demo mode is tried with. */
export function DemoAccount() {
  const { t } = useTranslation();
  const { username, password } = useDemo();
  const fields = [
    { label: t("auth.fields.username"), value: username },
    { label: t("auth.fields.password"), value: password },
  ];

  return (
    <Alert variant="info">
      <FlaskConicalIcon />
      <AlertTitle>{t("demo.account")}</AlertTitle>
      <AlertDescription>
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
          {fields.map(({ label, value }) => (
            <div key={label} className="contents">
              <dt>{label}</dt>
              <dd dir="ltr" className="justify-self-start font-mono font-semibold select-text">
                {value}
              </dd>
            </div>
          ))}
        </dl>
      </AlertDescription>
    </Alert>
  );
}
